//! Folders for files that are needed for a moment. Everybody on the computer can write to the
//! system's temporary folder, so a name that can be guessed is a trap: somebody else makes the
//! folder first and swaps the program in it before it is run. So these have a random name, are
//! made here or not at all, and only their owner can open them.
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;

/// A new, empty, private folder. Whoever asks for it removes it.
pub fn folder(what: &str) -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let mut trouble = String::new();
    for _ in 0..16 {
        // the standard library seeds these from the system's random numbers
        let word = || std::collections::hash_map::RandomState::new().build_hasher().finish();
        let d = base.join(format!("firefly-{what}-{:016x}{:016x}", word(), word()));
        #[allow(unused_mut)]
        let mut make = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        match make.create(&d) {
            Ok(()) => return Ok(d),
            Err(e) => {
                trouble = e.to_string();
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    let _ = std::fs::create_dir_all(&base);
                }
            }
        }
    }
    Err(format!("cannot make a folder for temporary files in '{}': {trouble}", base.display()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn folders_are_new_and_private() {
        let (a, b) = (super::folder("test").unwrap(), super::folder("test").unwrap());
        assert_ne!(a, b);
        assert!(a.is_dir() && std::fs::read_dir(&a).unwrap().next().is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&a).unwrap().permissions().mode() & 0o777, 0o700);
        }
        std::fs::remove_dir(a).unwrap();
        std::fs::remove_dir(b).unwrap();
    }
}
