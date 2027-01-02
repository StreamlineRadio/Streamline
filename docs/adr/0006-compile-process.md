# ADR 0006: how plugins are compiled, and how their code is kept (PLG-35)

- Status: accepted. On Windows and macOS only the tests in CI ran, there are no measurements (see Not measured)
- Date: 2026-12-26
- Issue: #871 (PLG-35)
- Feeds: #266 (users can install plugins)
- Builds on: ADR 0002, #260 and #797

## Context

The logic of a plugin is WASM, and wasmtime compiles it to machine code. wasmtime has no limit on the memory and the time that this takes, and it can't stop halfway. A file of 2 KB took more than 2 GB.

Until now the app compiled plugins itself, on threads of its own. #797 added an estimate that refuses what takes too much. That is only an estimate, and there can be a kind of code that it misses. The system then runs out of memory and ends the app, and the stream goes with it.

Every plugin was also compiled again at every start, because there was no safe place to keep the machine code. `Component::deserialize` runs whatever is in the file.

## Decision

### The app starts itself to compile one plugin

The app starts its own program with `--compile-plugin`. `compile_if_asked()` is the first line of `main`, before the data folder, the single instance check, the database, the log, the audio and the window. That process compiles one component and ends.

- The argument only counts when it is the only one. A link or a file that the system opens is an argument too, so a link can never start this.
- It is the same program in every package, so an AppImage, a deb, the Windows installer and a macOS bundle need no extra file. On Linux the app starts `/proc/self/exe`. That is still the version that runs when an update has replaced the file. Windows and macOS have no such path, so a plugin that isn't in the cache can fail to load there after an update until the app restarts, because `current_exe` is the newer version then.
- Tests run in a test program and not in the app. There the test program starts itself with the name of one test, `compiles_for_the_other_tests`, and all that test does is compile. `apps/desktop/src-tauri/tests/compile_process.rs` does it with the real app.

The app writes the limits, the length and the component to stdin, and reads the code from stdout. It is one thread of the app that waits for this, `module-compiler`. It has the lowest priority and takes one plugin at a time, so there is never more than one such process. The process has at most 4 threads that compile, also at the lowest priority.

Another thread, `module-loader`, reads the cache and connects plugins to the app. So a plugin with code in the cache never waits for one that compiles. The plugins that do have to be compiled go in the order in which they were installed, whichever was read first.

### The limits

A plugin gets 1 GiB of memory and 120 seconds. When it goes over one, the process ends, the window of the plugin says that it couldn't be loaded, and the log has the reason. The app keeps that too, see The cache.

| System  | Who holds it to the memory limit           | How                                                                                                                               |
| ------- | ------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------- |
| Linux   | The kernel. The process sets it for itself | `RLIMIT_DATA`, before it reads anything of the plugin. It also puts itself first in line for when the computer runs out of memory |
| Windows | Windows, through a job                     | The process is in a job object with a memory limit before it gets anything of the plugin                                          |
| macOS   | The app                                    | It looks every 20 ms how much memory the process has, and ends it above the limit                                                 |

- `RLIMIT_AS` counts address space. It would count the libraries of the app, which are hundreds of MB, and everything that is only reserved. `RLIMIT_DATA` counts the memory that the process can write to. A cgroup would do too, but not every system lets a user make one.
- macOS has these limits as well, but doesn't promise to keep to them. In 20 ms a process can get a few hundred MB more, so there the limit isn't exact.
- 1 GiB: the largest real file that I tried, 4.7 MB, took 380 MB. An empty component takes 14 MB.
- 120 seconds: that file took 1.6 seconds. The process has the lowest priority, so on a busy computer it can take many times longer.
- The code can be 128 MiB. The real files became 1 to 6 times as large, and the largest was 21 MB.

The estimate of #797 stays, as the first check. It now runs in the process too, because reading a hostile file is also work. It can be 1.5 GB, more than the process gets, because the real files took between a quarter and a half of their estimate.

### Quit and crash

- The app keeps stdin open until it has the code. When the app is gone, the system closes it, and the process ends itself. This also works after a crash.
- On Windows the job closes with the app, and Windows ends the process.
- At a quit, and when nobody waits for the plugin any more, the app ends the process at once.
- When the process crashes, only that plugin isn't loaded.

### The cache

`cache/compiled-plugins` in the data folder has one file for each plugin, named after its id. The file has a SHA-256 hash, a key and the code. The key is a hash of the component and of what wasmtime calls the compatibility hash: its version, the processor and the settings.

- Code only goes in when a process of the app made it, and wasmtime could load it.
- Before code is loaded, the app reads the whole file and checks the hash and the key over what it read. It loads those same bytes, so a change in between does nothing. When something is wrong, the plugin is compiled again and the file is replaced. wasmtime checks the version and the settings once more.
- When a plugin goes over a limit, or the estimate refuses it, the reason goes in the file instead of code. The next start then refuses the plugin at once, and doesn't take the same 120 seconds again. That only counts for the same limits and the same version of the app.
- A busy computer can be the cause too, so a kept refusal never has the last word. "Load again" in the window of the plugin compiles for real, and so does turning the plugin on. For a plugin without a window a kept refusal doesn't count at all. Nothing in the app shows that such a plugin isn't there, so nobody would ask for it again. One that is always too large is then compiled at every start, and the plugins after it that aren't in the cache wait for that.
- The cache can be 512 MiB. When there is more, the code that was not used for the longest time goes.
- When the app starts, the code of plugins that are no longer installed goes. An update of a plugin replaces the file of the old version.
- The folder can be deleted at any time. When the app can't write there, plugins still load, and are compiled every time. A folder in it is deleted when the app saves code there.

### What the hash protects against, and what not

The hash is there for damage, an old file and a file in the wrong place. Someone who can write in the data folder can also make a file with a right hash, and the app would run that code. I looked at who that is:

- The logic of a plugin has the same rights as a program that runs as the user, since #943 (ADR 0002). What it damages by mistake is made again. The UI of a plugin can't write here, because it is in a sandboxed frame. The only name that a plugin chooses is its id, which can't have a slash.
- Another user of the computer can't. The folder belongs to the user, and the files can only be read and written by the user.
- A program that runs as the user can. That program can also change the settings of the app, put a plugin in the database, start the app with a library of its own (`LD_PRELOAD`), or replace the app when the user has it as an AppImage. It gets nothing from the cache that it doesn't have.

A signature with a key would only help when that program can't read the key. A key in a file has the same owner. The keychain gives it to every program of the user on Linux and Windows. So there is no key.

The process isn't a sandbox either. It keeps a plugin from taking the memory or the time. When there is a bug in wasmtime that lets a plugin run code while it is compiled, that code has the rights of the user. A plugin that takes over the process this way also decides what it answers, and that answer runs in the app itself and stays in the cache.

## Measurements

Release build on a desktop with Linux. The files are WASM from other projects, put in a component. "Before" is the app that compiles by itself, on all cores and without a cache.

| Component | Before | First load | From the cache | Memory of the app before | Memory of the app now |
| --------- | ------ | ---------- | -------------- | ------------------------ | --------------------- |
| 80 KB     | 15 ms  | 40 ms      | 1 ms           | 36 MB                    | 8 MB                  |
| 2.3 MB    | 290 ms | 690 ms     | 16 ms          | 377 MB                   | 32 MB                 |
| 3.4 MB    | 374 ms | 868 ms     | 18 ms          | 443 MB                   | 40 MB                 |
| 4.7 MB    | 485 ms | 1600 ms    | 28 ms          | 809 MB                   | 58 MB                 |

The memory is the most that the program ever had, in a program that only loads this plugin. After the load it was 762 MB for the largest file before, and is 33 MB now. Rust and the system keep much of what wasmtime gives back.

The code still counted its instructions then. Since #958 it doesn't, and a first load takes a fifth less time. [ADR 0002](./0002-wasm-runtime.md#what-it-saves-to-not-count-instructions) has those numbers.

### The estimate against the real memory

A test compiles 16 components that each have a lot of one thing, with a limit of what the estimate says and 20 to 32 MB for the process itself. It always uses 4 threads, because the estimate has room for the 4 largest functions at once, and with fewer it takes less. When one needs more, the test is red. So an update of wasmtime that needs more memory for something shows up there. On Linux it also checks that the estimate isn't more than 10 times too high.

The test found that five numbers of #797 were too low, by 3 to 70%. They are higher now:

- calls with many values
- a function without variables that has many branches
- memory that starts with something in it
- data for a place that is computed
- a table that is filled by code

The imports of a core module that nothing uses weren't counted at all. Each takes about 0.8 KB, and the estimate counts 2 KB.

## Not measured

- The times and the memory on Windows and macOS.
- How far a process gets over the limit on macOS.
- Computers with less than 4 cores.
