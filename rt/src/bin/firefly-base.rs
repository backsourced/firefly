//! The ready-made executable for `firefly build` without a C compiler: the whole runtime, and behind
//! it the program that the compiler attached (see ../program.rs).

fn main() {
    firefly_rt::program::start();
}
