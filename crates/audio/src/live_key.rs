//! Live keys: what a node shows while it renders, such as the gain an AGC works out.

use std::sync::Arc;

use crossbeam_utils::atomic::AtomicCell;

/// A value of which only the latest counts. The node sets it in every block, and the control side
/// holds a clone. A consumer of the fan-out thread reads that and publishes it as a live field of
/// the store, as `playhead_publisher` does with a position. There is no queue between the two, so a
/// key that nobody reads costs one store per block.
pub struct LiveKey<T>(Arc<AtomicCell<T>>);

impl<T> Clone for LiveKey<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: Copy> LiveKey<T> {
    pub fn new(initial: T) -> Self {
        const {
            assert!(
                AtomicCell::<T>::is_lock_free(),
                "the render thread sets it, so it has to fit in an atomic"
            );
        }
        Self(Arc::new(AtomicCell::new(initial)))
    }

    pub fn set(&self, value: T) {
        self.0.store(value);
    }

    pub fn get(&self) -> T {
        self.0.load()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Block;
    use crate::graph::{Graph, GraphBuilder, Node};
    use crate::test_nodes::Constant;

    /// Shows the first sample of every block, and whether it is over 0.5.
    #[derive(Clone)]
    struct Shows {
        sample: LiveKey<f32>,
        is_loud: LiveKey<bool>,
    }

    impl Node for Shows {
        fn process(&mut self, inputs: &[Block], output: &mut Block) {
            *output = inputs[0];
            let sample = output[0][0];
            self.sample.set(sample);
            self.is_loud.set(sample > 0.5);
        }
    }

    fn graph_with(keys: &Shows, value: f32) -> Graph {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(value));
        let output_node = builder.add(keys.clone());
        builder.connect(source, output_node);
        builder.compile(output_node).unwrap()
    }

    #[test]
    fn it_holds_what_the_node_set_last_also_from_the_next_graph() {
        let keys = Shows {
            sample: LiveKey::new(0.0),
            is_loud: LiveKey::new(false),
        };
        let mut first = graph_with(&keys, 0.25);
        let mut second = graph_with(&keys, 0.75);

        first.render();
        assert_eq!((keys.sample.get(), keys.is_loud.get()), (0.25, false));

        second.render();
        assert_eq!((keys.sample.get(), keys.is_loud.get()), (0.75, true));
    }
}
