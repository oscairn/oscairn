fn main() {
    let elements = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../slint");
    let config = slint_build::CompilerConfiguration::new().with_library_paths([("oscairn".to_string(), elements)].into());
    slint_build::compile_with_config("ui/reactive-sine.slint", config).unwrap();
}
