fn main() {
    // embed_migrations! only tracks the files it includes, not new ones.
    println!("cargo:rerun-if-changed=migrations");
}
