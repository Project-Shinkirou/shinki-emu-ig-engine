fn main() -> std::io::Result<()> {
    for arg in std::env::args_os().skip(1) {
        println!("{:?}", shinki_emu_ig_engine::inspect(std::path::Path::new(&arg))?);
    }
    Ok(())
}
