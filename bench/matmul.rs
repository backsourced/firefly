fn main() {
    let n: usize = std::hint::black_box(500);
    let mut a = vec![0.0f64; n * n];
    let mut b = vec![0.0f64; n * n];
    let mut c = vec![0.0f64; n * n];
    for i in 0..n { for j in 0..n {
        a[i * n + j] = (i + j) as f64 / n as f64;
        b[i * n + j] = (i as i64 - j as i64) as f64 / n as f64;
    } }
    for i in 0..n { for k in 0..n {
        let aik = a[i * n + k];
        for j in 0..n { c[i * n + j] += aik * b[k * n + j]; }
    } }
    let s: f64 = c.iter().sum();
    println!("{:.3}", s);
}
