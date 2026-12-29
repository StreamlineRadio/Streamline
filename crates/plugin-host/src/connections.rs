//! The connections of a module. The library has them, and this is what it doesn't limit: how many there
//! are (see [`Wasi::open_place`]), and how many threads look up the name of a server.

use std::mem;
use std::pin::Pin;
use std::sync::Arc;
use std::vec;

use wasmtime::StoreContextMut;
use wasmtime::component::{HasSelf, Linker, Resource, ResourceTable, ResourceType};
use wasmtime_wasi::async_trait;
use wasmtime_wasi::p2::bindings::sockets::instance_network;
use wasmtime_wasi::p2::bindings::sockets::ip_name_lookup::{
    self, Host as _, HostResolveAddressStream, ResolveAddressStream,
};
use wasmtime_wasi::p2::bindings::sockets::network::{
    self, ErrorCode, HostNetwork, IpAddress, IpAddressFamily, Network,
};
use wasmtime_wasi::p2::bindings::sockets::tcp::HostTcpSocket;
use wasmtime_wasi::p2::bindings::sockets::tcp_create_socket::Host as _;
use wasmtime_wasi::p2::bindings::sockets::udp_create_socket::Host as _;
use wasmtime_wasi::p2::{
    DynInputStream, DynOutputStream, DynPollable, Pollable, SocketError, SocketResult, TcpSocket,
    UdpSocket, subscribe,
};
use wasmtime_wasi::runtime::{AbortOnDropJoinHandle, poll_noop, spawn};
use wasmtime_wasi::sockets::{WasiSocketsCtx, WasiSocketsCtxView};

use crate::logic::InstanceState;
use crate::wasi::Wasi;

type Accepted = (
    Resource<TcpSocket>,
    Resource<DynInputStream>,
    Resource<DynOutputStream>,
);

/// Has the place of these functions of the library, which has the others. The names have the version of
/// WASI that the library has. With another one these would have no place, and the tests of the limits
/// find that.
pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    linker.allow_shadowing(true);
    ip_name_lookup::add_to_linker::<_, HasSelf<Wasi>>(linker, |state| &mut state.wasi)?;
    linker
        .instance("wasi:sockets/tcp-create-socket@0.2.12")?
        .func_wrap_async("create-tcp-socket", |mut store, (family,)| {
            Box::new(async move { answer(store.data_mut().wasi.new_tcp_socket(family).await) })
        })?;
    linker
        .instance("wasi:sockets/udp-create-socket@0.2.12")?
        .func_wrap_async("create-udp-socket", |mut store, (family,)| {
            Box::new(async move { answer(store.data_mut().wasi.new_udp_socket(family).await) })
        })?;
    let mut tcp = linker.instance("wasi:sockets/tcp@0.2.12")?;
    tcp.func_wrap_async("[method]tcp-socket.accept", |mut store, (listener,)| {
        Box::new(async move { answer(store.data_mut().wasi.accept(listener).await) })
    })?;
    tcp.resource(
        "tcp-socket",
        ResourceType::host::<TcpSocket>(),
        close::<TcpSocket>,
    )?;
    let mut udp = linker.instance("wasi:sockets/udp@0.2.12")?;
    udp.resource(
        "udp-socket",
        ResourceType::host::<UdpSocket>(),
        close::<UdpSocket>,
    )?;
    linker.allow_shadowing(false);
    Ok(())
}

/// As the module gets it. Only what isn't an error of WASI ends the module.
fn answer<T>(done: SocketResult<T>) -> wasmtime::Result<(Result<T, ErrorCode>,)> {
    Ok((match done {
        Ok(done) => Ok(done),
        Err(err) => Err(err.downcast()?),
    },))
}

fn close<Socket: Send + 'static>(
    mut store: StoreContextMut<'_, InstanceState>,
    socket: u32,
) -> wasmtime::Result<()> {
    let wasi = &mut store.data_mut().wasi;
    wasi.table.delete(Resource::<Socket>::new_own(socket))?;
    wasi.sockets.remove(&socket);
    Ok(())
}

impl Wasi {
    fn library(&mut self) -> WasiSocketsCtxView<'_> {
        WasiSocketsCtxView {
            ctx: self.wasi_ctx.sockets(),
            table: &mut self.table,
        }
    }

    async fn new_tcp_socket(
        &mut self,
        family: IpAddressFamily,
    ) -> SocketResult<Resource<TcpSocket>> {
        let place = self.open_place().await.ok_or(ErrorCode::NewSocketLimit)?;
        let socket = self.library().create_tcp_socket(family)?;
        self.sockets.insert(socket.rep(), place);
        Ok(socket)
    }

    async fn new_udp_socket(
        &mut self,
        family: IpAddressFamily,
    ) -> SocketResult<Resource<UdpSocket>> {
        let place = self.open_place().await.ok_or(ErrorCode::NewSocketLimit)?;
        let socket = self.library().create_udp_socket(family).await?;
        self.sockets.insert(socket.rep(), place);
        Ok(socket)
    }

    async fn accept(&mut self, listener: Resource<TcpSocket>) -> SocketResult<Accepted> {
        let place = self.open_place().await.ok_or(ErrorCode::NewSocketLimit)?;
        let accepted = self.library().accept(listener)?;
        self.sockets.insert(accepted.0.rep(), place);
        Ok(accepted)
    }
}

impl network::Host for Wasi {
    fn convert_error_code(&mut self, err: SocketError) -> wasmtime::Result<ErrorCode> {
        self.library().convert_error_code(err)
    }

    fn network_error_code(
        &mut self,
        err: Resource<wasmtime::Error>,
    ) -> wasmtime::Result<Option<ErrorCode>> {
        self.library().network_error_code(err)
    }
}

impl HostNetwork for Wasi {
    fn drop(&mut self, network: Resource<Network>) -> wasmtime::Result<()> {
        HostNetwork::drop(&mut self.library(), network)
    }
}

/// The addresses of a server, in the place of the ones of the library. That starts a thread for each at
/// once, also when the module is done with the ones before.
enum Lookup {
    Busy(AbortOnDropJoinHandle<SocketResult<Vec<IpAddress>>>),
    Done(SocketResult<vec::IntoIter<IpAddress>>),
}

fn lookup(addresses: &Resource<ResolveAddressStream>) -> Resource<Lookup> {
    Resource::new_borrow(addresses.rep())
}

async fn look_up(mut sockets: WasiSocketsCtx, name: String) -> SocketResult<Vec<IpAddress>> {
    let mut library = WasiSocketsCtxView {
        ctx: &mut sockets,
        table: &mut ResourceTable::new(),
    };
    let network = instance_network::Host::instance_network(&mut library);
    let stream = library.resolve_addresses(network.map_err(SocketError::trap)?, name)?;
    library.table.get_mut(&stream)?.ready().await;
    let mut addresses = Vec::new();
    while let Some(address) = library.resolve_next_address(Resource::new_borrow(stream.rep()))? {
        addresses.push(address);
    }
    Ok(addresses)
}

#[async_trait]
impl Pollable for Lookup {
    async fn ready(&mut self) {
        if let Lookup::Busy(work) = self {
            *self = Lookup::Done(work.await.map(Vec::into_iter));
        }
    }
}

impl ip_name_lookup::Host for Wasi {
    fn resolve_addresses(
        &mut self,
        network: Resource<Network>,
        name: String,
    ) -> SocketResult<Resource<ResolveAddressStream>> {
        self.table.get(&network)?;
        let (calls, sockets) = (Arc::clone(&self.calls), self.wasi_ctx.sockets().clone());
        let work = spawn(async move { calls.follow(look_up(sockets, name)).await });
        let addresses = self.table.push(Lookup::Busy(work))?;
        Ok(Resource::new_own(addresses.rep()))
    }
}

impl HostResolveAddressStream for Wasi {
    fn resolve_next_address(
        &mut self,
        addresses: Resource<ResolveAddressStream>,
    ) -> SocketResult<Option<IpAddress>> {
        let lookup = self.table.get_mut(&lookup(&addresses))?;
        // Not every module subscribes before it asks again.
        let _ = poll_noop(Pin::new(&mut lookup.ready()));
        match lookup {
            Lookup::Busy(_) => Err(ErrorCode::WouldBlock.into()),
            Lookup::Done(Ok(addresses)) => Ok(addresses.next()),
            Lookup::Done(failed) => {
                let failed = mem::replace(failed, Ok(Vec::new().into_iter()));
                failed.map(|_| None)
            }
        }
    }

    fn subscribe(
        &mut self,
        addresses: Resource<ResolveAddressStream>,
    ) -> wasmtime::Result<Resource<DynPollable>> {
        subscribe(&mut self.table, lookup(&addresses))
    }

    async fn drop(&mut self, addresses: Resource<ResolveAddressStream>) -> wasmtime::Result<()> {
        self.table
            .delete(Resource::<Lookup>::new_own(addresses.rep()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::{sleep, timeout};

    use super::*;

    /// The standard library of a module does, and another component doesn't have to.
    #[tokio::test]
    async fn a_module_can_ask_for_the_addresses_until_they_are_there() {
        let mut wasi = Wasi::of_a_test();
        let network = instance_network::Host::instance_network(&mut wasi.library()).unwrap();
        let addresses = wasi
            .resolve_addresses(network, "127.0.0.1".to_owned())
            .unwrap();
        let mut next = || wasi.resolve_next_address(Resource::new_borrow(addresses.rep()));

        let first = timeout(Duration::from_secs(5), async {
            loop {
                match next().map_err(|err| err.downcast().unwrap()) {
                    Err(ErrorCode::WouldBlock) => sleep(Duration::from_millis(5)).await,
                    answer => return answer,
                }
            }
        });
        let first = first.await.expect("it is there").unwrap();

        assert!(matches!(first, Some(IpAddress::Ipv4((127, 0, 0, 1)))));
        assert!(next().unwrap().is_none());
    }
}
