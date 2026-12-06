fn main() -> Result<(), Box<dyn std::error::Error>> {
    let schema = "proto/gtfs-realtime.proto";
    println!("cargo:rerun-if-changed={schema}");
    let mut compiler = protox::Compiler::new(["proto"])?;
    compiler.include_imports(true).open_file(schema)?;
    if cfg!(feature = "inspect") {
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
        std::fs::write(
            out.join("gtfs-realtime-descriptors.bin"),
            compiler.encode_file_descriptor_set(),
        )?;
    }
    let descriptors = compiler.include_source_info(true).file_descriptor_set();
    prost_build::Config::new().compile_fds(descriptors)?;
    Ok(())
}
