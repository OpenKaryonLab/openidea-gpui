//! A program for a script of the tests on Windows, which runs no script as a program: runs `python3` with the script
//! next to this executable, named like it with `.py`, and its own arguments, and exits as that does. Built by
//! `common::python_program`.

fn main() {
    let script = std::env::current_exe().expect("the launcher's path").with_extension("py");
    match std::process::Command::new("python3").arg(script).args(std::env::args_os().skip(1)).status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("could not run python3: {error}");
            std::process::exit(127)
        }
    }
}
