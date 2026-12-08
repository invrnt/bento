//! `python -m bento.interfaces.desktop`: the launcher entry (the `bento-sidecar` binary calls [`main`]).

/// Runs the launcher with the process arguments (without the program name) and returns the exit code.
pub fn main() -> i32 {
    crate::desktop::launcher::main(std::env::args().skip(1).collect())
}
