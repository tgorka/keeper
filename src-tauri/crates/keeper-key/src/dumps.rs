//! A process with a key leaves no dumps (AD-17).

use rustix::process::{set_dumpable_behavior, setrlimit, DumpableBehavior, Resource, Rlimit};

/// Before the first key: no core file of this process or of a program it
/// starts, and no look into its memory or its open files by another program of
/// the same user. Whoever cannot have that starts nothing.
pub fn leave_no_dumps() -> std::io::Result<()> {
    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    setrlimit(Resource::Core, none)?;
    set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    Ok(())
}
