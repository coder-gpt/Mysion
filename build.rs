fn main() {
    // Credentials are compiled in from the build environment (GitHub Actions secrets).
    println!("cargo:rerun-if-env-changed=CLOUDFLARE_ACCOUNT_ID");
    println!("cargo:rerun-if-env-changed=CLOUDFLARE_API_TOKEN");
    println!("cargo:rerun-if-env-changed=BREVO_API_KEY");
    println!("cargo:rerun-if-env-changed=BREVO_SENDER");
    println!("cargo:rerun-if-env-changed=MYSION_VERSION");
}
