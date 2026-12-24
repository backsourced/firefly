use std::collections::HashMap;
fn main() {
    let mut m: HashMap<i64, i64> = HashMap::new();
    for i in 0..2000000i64 {
        m.insert((i * 7919) & 0xfffff, i);
    }
    let mut s = 0i64;
    for _ in 0..5 {
        for i in 0..2000000i64 {
            s += m.get(&i).copied().unwrap_or(0);
        }
    }
    println!("{} {}", m.len(), s);
}
