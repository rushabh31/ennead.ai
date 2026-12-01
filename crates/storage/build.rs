fn main() {
    // `sqlx::migrate!` embeds the files; rebuild when a migration is added.
    println!("cargo:rerun-if-changed=../../db/migrations");
}
