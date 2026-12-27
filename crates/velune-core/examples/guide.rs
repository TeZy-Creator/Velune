//! Prints what agents read: `cargo run -p velune-core --example guide [topic]`.
fn main() {
    let t = std::env::args().nth(1).unwrap_or("start".into());
    match velune_core::reference::topic(&t) {
        Some(text) => println!("{text}"),
        None => eprintln!("topics: {}", velune_core::reference::TOPICS.join(", ")),
    }
}
