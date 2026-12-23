fn main() {
    // Credentials are compiled in from the build environment (GitHub Actions secrets).
    println!("cargo:rerun-if-env-changed=CLOUDFLARE_ACCOUNT_ID");
    println!("cargo:rerun-if-env-changed=CLOUDFLARE_API_TOKEN");
    for v in ["EMAILJS_SERVICE_ID", "EMAILJS_TEMPLATE_ID", "EMAILJS_PUBLIC_KEY", "EMAILJS_PRIVATE_KEY"] {
        println!("cargo:rerun-if-env-changed={v}");
    }
    println!("cargo:rerun-if-env-changed=MYSION_VERSION");
}
