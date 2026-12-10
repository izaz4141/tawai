//! Device tagging with Tawai's tweak prefix.

pub use nadeko_core::device_tagging::ct;

pub fn oc(k: &str, di: &str) -> Result<String, String> {
    nadeko_core::device_tagging::oc(k, di, "tawai")
}

pub fn dii(ii: &str, di: &str) -> Result<String, String> {
    nadeko_core::device_tagging::dii(ii, di, "tawai")
}
