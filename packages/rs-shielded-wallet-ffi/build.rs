fn main() {
    uniffi::generate_scaffolding("src/dash.udl").expect("src/dash.udl is a valid interface");
}
