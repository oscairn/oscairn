// `@oscairn` names the elements' folder, as a module of its own names it wherever it keeps them.
fn main() {
    let elements = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../slint");
    let config = slint_build::CompilerConfiguration::new().with_library_paths([("oscairn".to_string(), elements)].into());
    slint_build::compile_with_config("ui/gain.slint", config).unwrap();
}
