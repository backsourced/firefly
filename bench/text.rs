fn main() {
    let mut p = vec![];
    for i in 0..1000000 {
        p.push(format!("item {}: {}", i, i * 3));
    }
    let all = p.join("\n");
    let mut n = 0;
    for l in all.lines() {
        let f: Vec<String> = l.split(' ').map(|s| s.to_string()).collect();
        n += f[2].len();
        if l.contains("99") {
            n += 1;
        }
        n += f[1].to_uppercase().len();
    }
    println!("{} {}", all.len(), n);
}
