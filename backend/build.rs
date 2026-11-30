// sqlx::migrate! embeds migrations/ into the binary at compile time, but
// cargo doesn't know to rebuild when a .sql file changes. Without this a
// new migration can be silently left out of the next build.
fn main() {
    println!("cargo:rerun-if-changed=../migrations");
}
