fn main() {
    let n: usize = std::hint::black_box(30_000_000);
    let mut composite = vec![0i64; n + 1];
    let mut i = 2usize;
    while i * i <= n {
        if composite[i] == 0 {
            let mut j = i * i;
            while j <= n { composite[j] = 1; j += i; }
        }
        i += 1;
    }
    let mut count = 0;
    for k in 2..=n { if composite[k] == 0 { count += 1; } }
    println!("{}", count);
}
