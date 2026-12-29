use slint_build::CompilerConfiguration;

fn main() -> Result<(), slint_build::CompileError> {
    // O estilo vale para os widgets da std-widgets, como a barra de rolagem.
    let config = CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config)
}
