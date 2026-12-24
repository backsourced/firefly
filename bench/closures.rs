fn main() {
    let mut t = 0i64;
    for k in 0..20 {
        let mut xs = vec![];
        for i in 0..1000000i64 {
            xs.push(i + k);
        }
        let a: Vec<i64> = xs.iter().map(|n| n * 3).collect();
        let b: Vec<i64> = a.into_iter().filter(|n| n % 2 == 0).collect();
        t += b.iter().sum::<i64>();
    }
    println!("{}", t);
}
