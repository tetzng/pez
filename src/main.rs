use anyhow::Context;

fn main() -> anyhow::Result<()> {
    let seconds = match std::env::var("PEZ_GIT_TIMEOUT_SECONDS") {
        Ok(raw) => raw.parse::<i32>().ok(),
        Err(std::env::VarError::NotPresent) => Some(30),
        Err(_) => None,
    };
    let timeout = seconds
        .filter(|seconds| *seconds > 0)
        .and_then(|seconds| seconds.checked_mul(1000))
        .context(
            "PEZ_GIT_TIMEOUT_SECONDS must be a positive whole number of seconds up to 2147483",
        )?;

    unsafe {
        git2::opts::set_server_connect_timeout_in_milliseconds(timeout)?;
        git2::opts::set_server_timeout_in_milliseconds(timeout)?;
    }
    run()
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
    pez::run().await
}
