//! A shallow Git smart HTTP fetch. Rust owns the only network connection.
//! Git verifies the pack in a fresh bare object store and reads exact objects.
//! No checkout, filters, repository-supplied commands or local credentials.

use std::{
    collections::BTreeMap,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

use atoll_part::Git;
use atoll_types::{ApiError, ErrorCode};
use reqwest::{Client, RequestBuilder, header::CONTENT_TYPE};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};
use url::Url;

use crate::hooks::{Answer, Reach, reach, resolve};

type Files = BTreeMap<String, Vec<u8>>;
type Result<T> = std::result::Result<T, ApiError>;

const FILES: usize = 1024;
const BYTES: usize = 32 * 1024 * 1024;
// Allow room for the commit, tree names, packet headers and compression.
const WIRE: usize = BYTES + 2 * 1024 * 1024;
const TIME: Duration = Duration::from_secs(20);

fn invalid(message: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn corrupt() -> ApiError {
    invalid("Git did not return the complete, verified commit. Check the full commit ID")
}

fn large() -> ApiError {
    invalid("Keep the Git folder within 32 MiB and the download within 34 MiB")
}

fn many() -> ApiError {
    invalid("Use at most 1024 files and directories in the Git folder")
}

fn unavailable() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "Could not read the public Git repository. Check the HTTPS address and try again",
    )
}

fn timeout() -> ApiError {
    ApiError::new(
        ErrorCode::Unavailable,
        "The Git fetch took too long. Use a smaller folder or upload it directly",
    )
}

/// Called on a blocking worker. DNS, negotiation, streaming, indexing and
/// reading objects share one deadline, including for a slow response body.
pub(super) fn fetch(source: &Git, deadline: Instant) -> Result<Files> {
    if !source.valid() {
        return Err(invalid(
            "Use a public HTTPS Git address and a full lowercase commit ID (40 or 64 hex digits)",
        ));
    }
    if deadline <= Instant::now() {
        return Err(timeout());
    }
    let deadline = deadline.min(Instant::now() + TIME);
    let files = tokio::runtime::Handle::try_current()
        .map_err(|_| unavailable())?
        .block_on(async {
            tokio::time::timeout_at(deadline.into(), async {
                let pack = download(source).await?;
                unpack(&pack, &source.commit).await
            })
            .await
            .map_err(|_| timeout())?
        })?;
    if Instant::now() >= deadline {
        return Err(timeout());
    }
    Ok(files)
}

async fn download(source: &Git) -> Result<Vec<u8>> {
    let url = Url::parse(&source.url).map_err(|_| invalid("Check the Git address"))?;
    let host = url.host_str().ok_or_else(unavailable)?;
    // Reject mixed answers too. Pin approved addresses for both requests
    // while retaining the original name for certificate verification.
    let addresses = resolve(&url, |ip| {
        if reach(ip) == Reach::Public {
            Answer::Use
        } else {
            Answer::Refuse
        }
    })
    .await
    .map_err(|_| invalid("Use a Git address reachable on the public internet"))?;
    let client = Client::builder()
        .tls_backend_rustls()
        .resolve_to_addrs(host, &addresses)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(Duration::from_secs(5))
        .timeout(TIME)
        .user_agent("Atoll")
        .build()
        .map_err(|_| unavailable())?;
    let advertisement = read(
        client.get(format!("{url}/info/refs?service=git-upload-pack")),
        "application/x-git-upload-pack-advertisement",
        64 * 1024,
    )
    .await?;
    let body = request(&advertisement, &source.commit)?;
    let response = read(
        client
            .post(format!("{url}/git-upload-pack"))
            .header(CONTENT_TYPE, "application/x-git-upload-pack-request")
            .body(body),
        "application/x-git-upload-pack-result",
        WIRE,
    )
    .await?;
    pack_data(&response)
}

async fn read(request: RequestBuilder, mime: &str, limit: usize) -> Result<Vec<u8>> {
    let mut response = request
        .header("Git-Protocol", "version=2")
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                timeout()
            } else {
                unavailable()
            }
        })?;
    if response.status().is_redirection() {
        return Err(invalid(
            "Use the final Git HTTPS address. Redirects are not followed",
        ));
    }
    if !response.status().is_success()
        || response
            .headers()
            .get(CONTENT_TYPE)
            .is_none_or(|value| value != mime)
    {
        return Err(unavailable());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if chunk.len() > limit - bytes.len() {
            return Err(if limit == WIRE {
                large()
            } else {
                invalid("The Git server sent more than 64 KiB of capabilities")
            });
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn packet<'a>(input: &mut &'a [u8]) -> Result<&'a [u8]> {
    let hex = str::from_utf8(input.split_off(..4).ok_or_else(corrupt)?).map_err(|_| corrupt())?;
    let size = usize::from_str_radix(hex, 16).map_err(|_| corrupt())?;
    input
        .split_off(..size.checked_sub(4).ok_or_else(corrupt)?)
        .ok_or_else(corrupt)
}

fn request(mut input: &[u8], commit: &str) -> Result<String> {
    let unsupported = || {
        invalid(
            "Use a Git server with smart HTTP version 2 and shallow fetches, or upload the folder",
        )
    };
    if packet(&mut input)? != b"version 2\n" {
        return Err(unsupported());
    }
    let mut shallow = false;
    let mut format = "sha1";
    while !input.starts_with(b"0000") {
        let line = str::from_utf8(packet(&mut input)?)
            .map_err(|_| corrupt())?
            .trim_end();
        if let Some(features) = line.strip_prefix("fetch=") {
            shallow = features.split_ascii_whitespace().any(|f| f == "shallow");
        } else if let Some(value) = line.strip_prefix("object-format=") {
            format = value;
        }
    }
    if !shallow {
        return Err(unsupported());
    }
    let line = |text: &str| format!("{:04x}{text}\n", text.len() + 5);
    let mut body = line("command=fetch");
    match (format, commit.len()) {
        ("sha1", 40) => (),
        ("sha256", 64) => body.push_str(&line("object-format=sha256")),
        _ => {
            return Err(invalid(
                "Use a full commit ID in this repository's object format",
            ));
        }
    }
    body.push_str("0001");
    for arg in [
        "no-progress",
        "ofs-delta",
        "deepen 1",
        &format!("want {commit}"),
        "done",
    ] {
        body.push_str(&line(arg));
    }
    body.push_str("0000");
    Ok(body)
}

fn pack_data(mut input: &[u8]) -> Result<Vec<u8>> {
    let mut section = packet(&mut input)?;
    if section == b"shallow-info\n" {
        while !input.starts_with(b"0001") {
            if !packet(&mut input)?.starts_with(b"shallow ") {
                return Err(corrupt());
            }
        }
        input = &input[4..];
        section = packet(&mut input)?;
    }
    if section != b"packfile\n" {
        return Err(corrupt());
    }
    let mut pack = Vec::with_capacity(input.len());
    while !input.starts_with(b"0000") {
        match packet(&mut input)? {
            [1, chunk @ ..] => pack.extend_from_slice(chunk),
            [2, ..] => {} // Never surface remote progress or error text.
            _ => return Err(corrupt()),
        }
    }
    if !matches!(input, b"0000" | b"00000002") || !pack.starts_with(b"PACK") {
        return Err(corrupt());
    }
    // One object per entry plus the commit and the top-level tree. Bound
    // Git's index allocations before passing it an untrusted pack header.
    let count = pack.get(8..12).ok_or_else(corrupt)?;
    if u32::from_be_bytes(count.try_into().map_err(|_| corrupt())?) as usize > FILES + 2 {
        return Err(many());
    }
    Ok(pack)
}

async fn git(dir: &Path, args: &[&str], input: &[u8], limit: usize) -> Result<Vec<u8>> {
    // All callers use local builtins. The only caller-supplied argument is
    // a full hexadecimal object ID. Do not inherit system or user config,
    // a credential helper, alternate object databases, templates or hooks.
    let mut child = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_PROTOCOL", "version=2")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOC_LIMIT", "41943040")
        .args([
            "-c",
            "core.deltaBaseCacheLimit=8m",
            "-c",
            "core.bigFileThreshold=8m",
        ])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| {
            ApiError::new(
                ErrorCode::Unavailable,
                "Install Git on the host or upload the part folder",
            )
        })?;
    let mut stdin = child.stdin.take().ok_or_else(unavailable)?;
    let stdout = child.stdout.take().ok_or_else(unavailable)?;
    let mut output = Vec::new();
    let write = async move {
        stdin.write_all(input).await.map_err(|_| corrupt())?;
        drop(stdin);
        Ok(())
    };
    let read = async {
        stdout
            .take(limit as u64 + 1)
            .read_to_end(&mut output)
            .await
            .map_err(|_| corrupt())?;
        if output.len() > limit {
            return Err(if limit > BYTES { large() } else { many() });
        }
        Ok(())
    };
    let wait = async {
        if !child.wait().await.map_err(|_| unavailable())?.success() {
            return Err(corrupt());
        }
        Ok(())
    };
    tokio::try_join!(write, read, wait)?;
    Ok(output)
}

async fn unpack(pack: &[u8], commit: &str) -> Result<Files> {
    let dir = tempfile::tempdir().map_err(|_| {
        ApiError::new(
            ErrorCode::Unavailable,
            "Could not stage Git files. Check free disk space",
        )
    })?;
    let path = dir.path();
    let format = if commit.len() == 40 {
        "--object-format=sha1"
    } else {
        "--object-format=sha256"
    };
    git(
        path,
        &["init", "--quiet", "--bare", "--template=", format],
        &[],
        1024,
    )
    .await?;
    // Check object hashes and structure. Missing parents are expected at
    // depth one. Every reachable tree and blob must be present below.
    git(
        path,
        &["index-pack", "--stdin", "--threads=1", "--fsck-objects"],
        pack,
        1024,
    )
    .await?;
    if git(path, &["cat-file", "-t", commit], &[], 64).await? != b"commit\n" {
        return Err(corrupt());
    }
    let tree = git(
        path,
        &["ls-tree", "-r", "-t", "-z", commit],
        &[],
        384 * FILES,
    )
    .await?;
    let entries = regular_files(&tree, commit.len())?;
    let mut query = Vec::new();
    for (id, _) in &entries {
        query.extend_from_slice(id.as_bytes());
        query.push(b'\n');
    }
    let data = git(path, &["cat-file", "--batch"], &query, BYTES + 96 * FILES).await?;
    contents(&entries, &data)
}

fn regular_files(tree: &[u8], width: usize) -> Result<Vec<(&str, &str)>> {
    let tree =
        str::from_utf8(tree).map_err(|_| invalid("Use UTF-8 file names in the Git folder"))?;
    let mut files = Vec::new();
    for (i, row) in tree.split_terminator('\0').enumerate() {
        if i >= FILES {
            return Err(many());
        }
        let (header, path) = row.split_once('\t').ok_or_else(corrupt)?;
        if path.len() > 240 || path.split('/').count() > 12 {
            return Err(invalid("Use Git paths within 12 levels and 240 bytes"));
        }
        if header.starts_with("040000 tree ") {
            continue;
        }
        let id = header
            .strip_prefix("100644 blob ")
            .or_else(|| header.strip_prefix("100755 blob "))
            .ok_or_else(|| {
                invalid("Use regular files in the Git folder. Remove links and nested repositories")
            })?;
        if id.len() != width || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(corrupt());
        }
        files.push((id, path));
    }
    Ok(files)
}

fn contents(entries: &[(&str, &str)], mut data: &[u8]) -> Result<Files> {
    let mut files = Files::new();
    let mut remaining = BYTES;
    for &(id, path) in entries {
        let newline = data.iter().position(|b| *b == b'\n').ok_or_else(corrupt)?;
        let header = str::from_utf8(&data[..newline]).map_err(|_| corrupt())?;
        let size = header
            .strip_prefix(id)
            .and_then(|s| s.strip_prefix(" blob "))
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(corrupt)?;
        remaining = remaining.checked_sub(size).ok_or_else(large)?;
        data = &data[newline + 1..];
        let blob = data.split_off(..size).ok_or_else(corrupt)?;
        data = data.strip_prefix(b"\n").ok_or_else(corrupt)?;
        if files.insert(path.to_owned(), blob.to_vec()).is_some() {
            return Err(corrupt());
        }
    }
    if !data.is_empty() {
        return Err(corrupt());
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn private_targets_are_rejected_before_connection() {
        for addr in ["127.0.0.1", "169.254.169.254", "10.1.1.1", "100.72.0.1"] {
            let source = Git {
                url: format!("https://{addr}/repo"),
                commit: "a".repeat(40),
            };
            assert!(
                download(&source)
                    .await
                    .unwrap_err()
                    .message
                    .contains("public internet")
            );
        }
    }

    #[test]
    fn incomplete_pin_and_expired_budget_do_not_start_a_fetch() {
        let mut source = Git {
            url: "https://example.org/books.git".into(),
            commit: "main".into(),
        };
        assert_eq!(
            fetch(&source, Instant::now()).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        source.commit = "b".repeat(40);
        assert_eq!(fetch(&source, Instant::now()).unwrap_err(), timeout());
    }

    #[test]
    fn reject_links_duplicate_blobs_missing_bytes_and_large_counts() {
        for mode in ["120000 blob", "160000 commit"] {
            let tree = format!("{mode} {}\tpart.toml\0", "a".repeat(40));
            assert!(regular_files(tree.as_bytes(), 40).is_err());
        }
        let entries = [("a", "part.toml"), ("a", "part.toml")];
        assert!(contents(&entries, b"a blob 1\nx\na blob 1\nx\n").is_err());
        assert!(contents(&entries[..1], b"a blob 2\nx\n").is_err());
        assert_eq!(
            contents(&entries[..1], b"a blob 33554433\n").unwrap_err(),
            large()
        );
        assert_eq!(
            pack_data(b"000dpackfile\n0011\x01PACK\0\0\0\x02\xff\xff\xff\xff0000").unwrap_err(),
            many()
        );
        assert!(pack_data(b"000dpackfile\n0005\x030000").is_err());
    }

    async fn object(path: &Path, args: &[&str], data: &[u8]) -> String {
        let out = git(path, args, data, 128).await.unwrap();
        String::from_utf8(out).unwrap().trim().to_owned()
    }

    // Exercise the real protocol and pack decoder entirely offline. Make
    // unreferenced objects only in a disposable bare store, without a
    // working copy, user identity, network listener or connection.
    #[tokio::test]
    async fn exact_git_commit_round_trips_and_rejects_another_pin() {
        round_trip("sha1", 40).await;
    }

    #[tokio::test]
    async fn exact_sha256_git_commit_round_trips_and_rejects_another_pin() {
        round_trip("sha256", 64).await;
    }

    async fn round_trip(format: &str, width: usize) {
        let repo = tempfile::tempdir().unwrap();
        let path = repo.path();
        git(
            path,
            &[
                "init",
                "--bare",
                "--quiet",
                "--template=",
                &format!("--object-format={format}"),
            ],
            &[],
            1024,
        )
        .await
        .unwrap();
        let file = b"format = 1\n";
        let blob = object(path, &["hash-object", "-w", "--stdin"], file).await;
        let tree = object(
            path,
            &["mktree"],
            format!("100644 blob {blob}\tpart.toml\n").as_bytes(),
        )
        .await;
        let body = format!("tree {tree}\nauthor CI <> 1 +0000\ncommitter CI <> 1 +0000\n\nTest\n");
        let commit = object(
            path,
            &["hash-object", "-w", "-t", "commit", "--stdin"],
            body.as_bytes(),
        )
        .await;
        let hello = git(
            path,
            &["upload-pack", "--stateless-rpc", "--advertise-refs", "."],
            &[],
            4096,
        )
        .await
        .unwrap();
        assert_eq!(commit.len(), width);
        let other_width = if width == 64 { 40 } else { 64 };
        assert!(request(&hello, &"1".repeat(other_width)).is_err());
        let query = request(&hello, &commit).unwrap();
        let reply = git(
            path,
            &[
                "-c",
                "uploadpack.allowAnySHA1InWant=true",
                "upload-pack",
                "--stateless-rpc",
                ".",
            ],
            query.as_bytes(),
            8192,
        )
        .await
        .unwrap();
        let pack = pack_data(&reply).unwrap();
        let files = unpack(&pack, &commit).await.unwrap();
        assert_eq!(files["part.toml"], file);
        assert!(unpack(&pack, &blob).await.is_err());
        assert!(unpack(&pack, &"1".repeat(width)).await.is_err());
        assert!(unpack(&pack[..pack.len() - 1], &commit).await.is_err());
    }
}
