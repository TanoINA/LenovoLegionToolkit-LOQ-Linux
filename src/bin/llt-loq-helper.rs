//! Allowlisted root helper binary invoked via pkexec.

use std::process::ExitCode;

use llt_loq::hardware::SysfsPaths;
use llt_loq::helper_logic::apply_action;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (ok, msg) = apply_action(&args, &SysfsPaths::default());
    if ok {
        println!("{msg}");
        ExitCode::SUCCESS
    } else {
        eprintln!("{msg}");
        ExitCode::FAILURE
    }
}
