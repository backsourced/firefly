use std::collections::HashMap;
fn main() {
    let mut m: HashMap<String, i64> = HashMap::new();
    let mut x: i64 = 12345;
    for _ in 0..3000000 {
        x = (x * 1103515245 + 12345) & 0x7fffffff;
        let w = format!("word{}", (x >> 8) % 50000);
        *m.entry(w).or_insert(0) += 1;
    }
    println!("{} {}", m.len(), m.values().max().unwrap());
}
