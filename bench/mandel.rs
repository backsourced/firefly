fn main() {
    let w: i64 = std::hint::black_box(1200);
    let mut total: i64 = 0;
    for py in 0..w { for px in 0..w {
        let x0 = px as f64 / w as f64 * 3.5 - 2.5;
        let y0 = py as f64 / w as f64 * 2.0 - 1.0;
        let (mut x, mut y, mut it) = (0.0f64, 0.0f64, 0i64);
        while x * x + y * y <= 4.0 && it < 300 {
            let xt = x * x - y * y + x0;
            y = 2.0 * x * y + y0;
            x = xt;
            it += 1;
        }
        total += it;
    } }
    println!("{}", total);
}
