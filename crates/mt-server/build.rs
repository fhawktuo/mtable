#[cfg(feature = "embed-web")]
mod bundle;

fn main() {
    #[cfg(feature = "embed-web")]
    bundle::generate();
    // 把 git 短哈希嵌进二进制：`mtable --version` 与 /readyz 可见。
    // 优先级：环境变量 MT_GIT_HASH（docker 构建时没有 .git，由 --build-arg 传入）> git > "unknown"。
    println!("cargo:rerun-if-env-changed=MT_GIT_HASH");
    if let Some(hash) = std::env::var("MT_GIT_HASH")
        .ok()
        .filter(|h| !h.trim().is_empty())
    {
        println!("cargo:rustc-env=MT_GIT_HASH={}", hash.trim());
        return;
    }
    let hash = std::process::Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    println!(
        "cargo:rustc-env=MT_GIT_HASH={}",
        hash.unwrap_or_else(|| "unknown".into())
    );
    println!("cargo:rerun-if-changed=.git/HEAD");
}
