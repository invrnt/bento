//! `python -m bento.interfaces.cli`: the `bento` entry (the `bento` binary calls [`main`]).

/// Runs the CLI with the process arguments (without the program name) and returns the exit code.
pub fn main() -> i32 {
    crate::main_module::main(std::env::args().skip(1).collect())
}
