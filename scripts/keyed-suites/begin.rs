//! Linked into every test program of `scripts/test-keyed.sh`, and into nothing
//! else: before `main`, the program tells that its data is protected and open.
//! Its data directory is the temporary one, where the suites make theirs.

extern "C" fn begin() {
    let Some(dir) = std::env::var_os("KEEPER_KEYED_SUITES") else {
        return;
    };
    let key = format!("x'{}'", "5a".repeat(32));
    let told = || -> Result<(), Box<dyn std::error::Error>> {
        let device = keeper_keyed::Device::new(dir, &["keyed-suites.db"]);
        let keyed = keeper_keyed::begin()?.locked(&device)?;
        keyed.unlock(keeper_keyed::Key::raw(key.into())?, keeper_keyed::Core::FirstStart)?;
        Ok(())
    };
    if let Err(error) = told() {
        eprintln!("keyed suites: {error}");
        std::process::exit(99);
    }
}

#[used]
#[no_mangle]
#[link_section = ".init_array"]
pub static KEEPER_KEYED_SUITES_BEGIN: extern "C" fn() = begin;
