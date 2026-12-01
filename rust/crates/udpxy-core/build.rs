//! With feature `c-oracle`, compile parts of the C original into a static
//! library for the differential tests in `tests/c_oracle.rs`.

fn main() {
    #[cfg(feature = "c-oracle")]
    oracle::build();
}

#[cfg(feature = "c-oracle")]
mod oracle {
    use std::path::PathBuf;

    pub fn build() {
        let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
        let c = manifest.join("../../../chipmunk");
        let files = ["rparse.c", "rtp.c", "util.c", "dpkt.c"];
        for f in files {
            println!("cargo:rerun-if-changed={}", c.join(f).display());
        }
        println!("cargo:rerun-if-changed=tests/oracle/stubs.c");
        let mut b = cc::Build::new();
        b.include(&c)
            .define("NDEBUG", None)
            .define("UDPXREC_MOD", None)
            .flag_if_supported("-w")
            .file(manifest.join("tests/oracle/stubs.c"));
        for f in files {
            b.file(c.join(f));
        }
        b.compile("udpxy_c_oracle");
    }
}
