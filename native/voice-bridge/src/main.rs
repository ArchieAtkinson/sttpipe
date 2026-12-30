mod plugin;

fn main() {
    // CLI, config and daemon wiring arrive in Task 8.
    let _ = plugin::loader::embedded_source;
}
