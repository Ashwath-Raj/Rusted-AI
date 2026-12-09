//! Build script ensuring Cargo tracks SQLx migration file changes in `./migrations`.

fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
