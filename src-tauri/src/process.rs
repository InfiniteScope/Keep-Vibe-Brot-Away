//! Noninteractive child processes. Keep command output bounded during pipe I/O.
use std::{ffi::OsStr, io, process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::{process::Command, time::timeout};

pub(crate) fn quiet(exe: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(exe);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command.kill_on_drop(true);
    command
}

/// Only a spawn error escapes. Do not expose CLI stderr or partial output.
pub(crate) async fn capture(mut cmd: Command, input: &[u8], limit: usize, seconds: u64) -> io::Result<Option<Vec<u8>>> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let pipe = async {
        let (mut stdin, mut stdout) = (child.stdin.take()?, child.stdout.take()?.take(limit as u64 + 1));
        let mut bytes = Vec::new();
        // Read and write concurrently. On overflow stop even if the child
        // has paused reading pending input to write the rest of its output.
        let read = async {
            stdout.read_to_end(&mut bytes).await?;
            reject_if!(bytes.len() > limit, io::Error::from(io::ErrorKind::InvalidData));
            Ok(())
        };
        tokio::try_join!(async move { stdin.write_all(input).await }, read).ok()?;
        child.wait().await.ok()?.success().then_some(bytes)
    };
    Ok(timeout(Duration::from_secs(seconds), pipe).await.ok().flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Use a local Git plumbing command without a repository or network.
    #[tokio::test]
    async fn pipe_bound_status_and_spawn_are_distinct() {
        let digest = || {
            let mut git = quiet("git");
            git.args(["hash-object", "--stdin"]);
            git
        };
        let bytes = vec![b'a'; 200_000];
        let actual = capture(digest(), &bytes, 128, 5).await.unwrap().unwrap();
        assert!(actual.len() >= 40 && actual[..40].iter().all(u8::is_ascii_hexdigit));
        assert_eq!(capture(digest(), &bytes, actual.len(), 5).await.unwrap(), Some(actual.clone()));
        assert_eq!(capture(digest(), &bytes, actual.len() - 1, 5).await.unwrap(), None);
        let mut invalid = digest();
        invalid.arg("--invalid-option");
        assert_eq!(capture(invalid, b"", 128, 5).await.unwrap(), None);
        assert!(capture(quiet("missing-kvba-fixture-09fc4763"), b"", 128, 5).await.is_err());
    }
}
