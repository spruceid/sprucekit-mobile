use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::{Zeroize, Zeroizing};

/// Raw credential material that is zeroized on drop, and that [`Wipeable::wipe`]
/// can zeroize in place through a shared reference.
///
/// Parsed credentials are shared behind `Arc` across the FFI boundary, so an
/// explicit end of life call only gets `&self`. The mutex lets that call clear
/// the buffer for every holder of the `Arc`, not only the caller.
pub(crate) struct Wipeable<T: Zeroize>(Mutex<Zeroizing<T>>);

impl<T: Zeroize> Wipeable<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Mutex::new(Zeroizing::new(value)))
    }

    /// Runs `f` with the material. After [`Wipeable::wipe`] the material is empty.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.lock())
    }

    /// Overwrites the material with zeros and empties it.
    pub(crate) fn wipe(&self) {
        self.lock().zeroize();
    }

    // A panic while the lock is held cannot leave the buffer half written in a
    // way that matters here, so a poisoned lock is still used.
    fn lock(&self) -> MutexGuard<'_, Zeroizing<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<T: Zeroize + Clone> Clone for Wipeable<T> {
    fn clone(&self) -> Self {
        Self::new(self.with(T::clone))
    }
}

// The material is the raw credential, so it is kept out of debug output and logs.
impl<T: Zeroize> fmt::Debug for Wipeable<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Wipeable(..)")
    }
}

impl<T: Zeroize + Serialize> Serialize for Wipeable<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.with(|value| value.serialize(serializer))
    }
}

impl<'de, T: Zeroize + Deserialize<'de>> Deserialize<'de> for Wipeable<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Self::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wipe_empties_the_material() {
        let secret = Wipeable::new(b"raw credential".to_vec());
        let copy = secret.clone();
        secret.wipe();
        assert!(secret.with(Vec::is_empty));
        // A clone owns its own buffer, so it is not wiped by the original.
        assert_eq!(copy.with(Vec::clone), b"raw credential".to_vec());
    }

    #[test]
    fn serde_is_transparent() {
        let secret = Wipeable::new("raw".to_string());
        let json = serde_json::to_string(&secret).unwrap();
        assert_eq!(json, "\"raw\"");
        let back: Wipeable<String> = serde_json::from_str(&json).unwrap();
        assert_eq!(back.with(String::clone), "raw");
    }
}
