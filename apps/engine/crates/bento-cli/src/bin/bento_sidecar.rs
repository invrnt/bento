//! `bento-sidecar`: drop-in for the Python desktop launcher (`api`, `worker`, `migrate`, `probe`,
//! `fake-telegram-serve`), run by the Electron host.

fn main() {
    std::process::exit(bento_cli::desktop::__main__::main());
}
