//! Carry the existing Rex WebSocket protocol over an OpenSSH stdio channel.
//! Discovery and forwarding share one authenticated channel per WebSocket.
use crate::{ClientError, endpoint::Io};
use serde_json::Value;
use std::{
    io,
    pin::Pin,
    process::Stdio,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf},
    process::{Child, ChildStdin, ChildStdout, Command},
};

pub(crate) fn valid_alias(alias: &str) -> bool {
    alias
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && alias.len() <= 253
        && alias
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

pub(crate) const SETUP_TIMEOUT: Duration = Duration::from_secs(20);

// Delimit the JSON with NUL. Wait for a single validated path on stdin before
// switching to the binary stream. Neither the path nor the alias is shell code.
const REMOTE: &str = concat!(
    "sh -c 'unset REX_SERVER; ",
    "command -v rex >/dev/null 2>&1 || exit 41; ",
    "command -v nc >/dev/null 2>&1 || exit 42; ",
    "rex --autostart=false --timeout 6s api call server.status </dev/null || exit 43; ",
    r#"printf "\000"; IFS= read -r socket || exit 44; "#,
    r#"test -S "$socket" || exit 45; exec nc -U "$socket"'"#,
);

fn primary(status: &Value) -> Result<String, ClientError> {
    status["listeners"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|l| l["primary"] == true && l["transport"] == "unix")
        .and_then(|l| l["addresses"][0].as_str())
        .filter(|path| path.starts_with('/') && !path.chars().any(char::is_control))
        .map(str::to_owned)
        .ok_or_else(|| ClientError::Protocol("No valid primary Rex Unix listener".into()))
}

// Never forward arbitrary remote output, account names or key paths to the UI.
fn failure(code: Option<i32>, prefix: &[u8]) -> &'static str {
    let msg = String::from_utf8_lossy(prefix).to_ascii_lowercase();
    match code {
        Some(41) => "Remote rex is missing from PATH",
        Some(42) => "Remote nc is missing from PATH",
        Some(43) => "Cannot query the remote Rex server. Check that it is running",
        _ if msg.contains("host key verification failed")
            || msg.contains("host identification has changed") =>
        {
            "SSH host key verification failed"
        }
        _ if msg.contains("permission denied") => {
            "SSH authentication failed. Check noninteractive access"
        }
        _ if msg.contains("could not resolve hostname") => "Cannot resolve SSH host",
        _ if msg.contains("connection refused") => "SSH connection refused",
        _ if msg.contains("timed out") => "SSH connection timed out",
        _ => "SSH discovery failed. Check SSH access and the remote shell",
    }
}

async fn read_status(reader: impl AsyncRead + Unpin) -> Result<Option<String>, ClientError> {
    const LIMIT: u64 = 1024 * 1024;
    let mut bytes = Vec::new();
    BufReader::new(reader.take(LIMIT))
        .read_until(0, &mut bytes)
        .await?;
    if bytes.len() == LIMIT as usize {
        return Err(ClientError::Protocol("Remote Rex status too large".into()));
    }
    if bytes.pop() != Some(0) {
        return Ok(None);
    }
    let status = serde_json::from_slice(&bytes).map_err(|_| {
        ClientError::Protocol("Invalid remote Rex status. Check shell startup output".into())
    })?;
    primary(&status).map(Some)
}

pub(crate) async fn connect(alias: &str) -> Result<Box<dyn Io>, ClientError> {
    if !valid_alias(alias) {
        return Err(ClientError::BadEndpoint("Expected an SSH alias".into()));
    }
    tokio::time::timeout(SETUP_TIMEOUT, setup(alias))
        .await
        .map_err(|_| ClientError::Timeout)?
}

const SSH_OPTIONS: &[&str] = &[
    "-T",
    // Older OpenSSH versions may predate these configuration keys.
    "-oIgnoreUnknown=StdinNull,RemoteCommand",
    "-oStdinNull=no",
    "-oRemoteCommand=none",
    "-oBatchMode=yes",
    "-oStrictHostKeyChecking=yes",
    "-oConnectTimeout=8",
    "-oServerAliveInterval=10",
    "-oServerAliveCountMax=3",
    "-oClearAllForwardings=yes",
    "-oForwardAgent=no",
    "-oForwardX11=no",
];

async fn setup(alias: &str) -> Result<Box<dyn Io>, ClientError> {
    let mut command = Command::new("ssh");
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command
        .kill_on_drop(true)
        .args(SSH_OPTIONS)
        .args(["--", alias, REMOTE])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| io::Error::other(format!("Cannot start OpenSSH: {e}")))?;
    let mut reader = child.stdout.take().expect("piped stdout");
    let mut writer = child.stdin.take().expect("piped stdin");
    let mut stderr = child.stderr.take().expect("piped stderr");
    // Drain throughout the session so verbose OpenSSH cannot block the pipe.
    let diagnostic = tokio::spawn(async move {
        let mut prefix = Vec::new();
        let _ = (&mut stderr).take(8192).read_to_end(&mut prefix).await;
        let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        prefix
    });
    let Some(socket) = read_status(&mut reader).await? else {
        let code = child.wait().await?.code();
        return Err(io::Error::other(failure(code, &diagnostic.await.unwrap_or_default())).into());
    };
    writer.write_all(format!("{socket}\n").as_bytes()).await?;
    writer.flush().await?;
    Ok(Box::new(Channel {
        reader,
        writer,
        seen: false,
        _child: child,
    }))
}

// The socket owns the child. This also cleans up failed or cancelled handshakes.
struct Channel {
    reader: ChildStdout,
    writer: ChildStdin,
    seen: bool,
    _child: Child,
}
impl AsyncRead for Channel {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.remaining();
        let result = Pin::new(&mut self.reader).poll_read(cx, buf);
        if !self.seen && before > 0 && matches!(result, Poll::Ready(Ok(()))) {
            if buf.remaining() == before {
                return Poll::Ready(Err(io::Error::other(
                    "SSH stream closed before handshake. Check remote nc -U support and socket access",
                )));
            }
            self.seen = true;
        }
        result
    }
}
impl AsyncWrite for Channel {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.writer).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.writer).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.writer).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Endpoint;
    #[test]
    #[ignore = "requires OpenSSH with -G and StdinNull support"]
    fn ssh_config_keeps_stdio_and_remote_command() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::write(
            &config,
            "Host studio\n    StdinNull yes\n    RemoteCommand tmux attach\n",
        )
        .unwrap();
        let out = std::process::Command::new("ssh")
            .args(["-G", "-F"])
            .arg(config)
            .args(SSH_OPTIONS)
            .args(["--", "studio", REMOTE])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let settings = String::from_utf8(out.stdout).unwrap();
        assert!(settings.lines().any(|s| s == "stdinnull no"));
        assert!(!settings.contains("tmux attach"));
    }

    #[test]
    fn aliases() {
        for a in ["ssh://studio", "ssh://dev-box-01", "ssh://office.example"] {
            let ep = Endpoint::parse(a).unwrap();
            assert_eq!(ep.display(), a);
            assert!(!ep.is_local());
        }
        for a in [
            "-F", "foo bar", "abc;sh", "me@host", "host:22", "a/b", "a?b", "",
        ] {
            assert!(Endpoint::parse(&format!("ssh://{a}")).is_err())
        }
    }
    #[test]
    fn explicit_ssh_only() {
        assert!(Endpoint::local_override("ssh://studio").is_none());
        let base = Duration::from_secs(8);
        for address in ["/tmp/rex.sock", "example.org:7878"] {
            assert_eq!(
                Endpoint::local_override(address)
                    .unwrap()
                    .handshake_budget(base),
                base
            );
        }
        assert_eq!(
            Endpoint::parse("ssh://studio")
                .unwrap()
                .handshake_budget(base),
            base + SETUP_TIMEOUT
        );
    }

    #[test]
    fn diagnostics_are_redacted() {
        assert_eq!(
            failure(Some(255), b"private@host: Permission denied (key)"),
            "SSH authentication failed. Check noninteractive access"
        );
        assert_eq!(
            failure(None, b"Host key verification failed."),
            "SSH host key verification failed"
        );
        assert_eq!(
            failure(Some(42), b"private"),
            "Remote nc is missing from PATH"
        );
        assert!(!failure(None, b"private").contains("private"));
    }

    #[tokio::test]
    async fn framed_status() {
        for path in ["/a b/o'neil", "relative", "/x\ny", "/x\r", "/x\0y"] {
            let v = serde_json::json!({"listeners":[{"primary":true,"transport":"unix","addresses":[path]}]});
            let mut buf = serde_json::to_vec_pretty(&v).unwrap();
            assert!(read_status(buf.as_slice()).await.unwrap().is_none());
            buf.push(0);
            let result = read_status(buf.as_slice()).await;
            if path == "/a b/o'neil" {
                assert_eq!(result.unwrap().unwrap(), path);
            } else {
                assert!(result.is_err());
            }
        }
        assert!(read_status(&b"banner\0"[..]).await.is_err());
        assert!(read_status(vec![1; 1024 * 1024].as_slice()).await.is_err());
    }

    #[test]
    fn only_primary() {
        let v = serde_json::json!({"listeners": [
            {"primary":false,"transport":"unix","addresses":["/old"]},
            {"primary":true,"transport":"unix","addresses":["/ok"]}
        ]});
        assert_eq!(primary(&v).unwrap(), "/ok");
        let tcp = serde_json::json!({"listeners": [
            {"primary":true,"transport":"tcp","addresses":["host:123"]}
        ]});
        assert!(primary(&tcp).is_err());
    }
}
