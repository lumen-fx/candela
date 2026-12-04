//! The transfer itself, against the crate's own loopback server.
//!
//! What these prove, once per concern:
//!
//! - a checksum is read in every spelling a checksum accepts, and refused in
//!   the ones it does not;
//! - the destination only ever holds a complete, verified file, and the temp
//!   file the bytes landed in is gone whichever way the transfer ended;
//! - a body the server declared no size for reports no total;
//! - `max_bytes` stops a body that is too large, before and during the read;
//! - `timeout_ms` fails a body that goes quiet, and never one that keeps
//!   arriving, however long it takes in all;
//! - a resuming transfer keeps its partial file through a failure or a
//!   cancel, continues it with a `Range` request, starts over when the server
//!   sends the whole body or refuses the range, and drops it when the
//!   finished file fails its checksum.

use std::path::{Path, PathBuf};

use candela_std_net::http::testkit::{BODY, DRIP_PAUSE, OTHER_BODY, STALL, TestServer};
use candela_std_net::http::transfer::{self, CANCELLED, Checksum, Control, Limits, Transferred};

/// A fresh directory to download into.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "candela-download-transfer-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// The sha256 of `bytes`, spelled the way a checksum is written.
fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    transfer::hex(Sha256::digest(bytes).as_slice())
}

/// The sha1 of `bytes`, spelled the way a checksum is written.
fn digest_sha1(bytes: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    transfer::hex(Sha1::digest(bytes).as_slice())
}

/// Every `.part-` file left in `dir`.
fn temps(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("listing")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".part-"))
        .collect();
    names.sort();
    names
}

/// One progress report: how much had arrived, and the size the server
/// declared.
type Report = (u64, Option<u64>);

/// What one download answered: its outcome, and every progress report it made.
type Downloaded = (Result<Transferred, String>, Vec<Report>);

/// Download one URL, counting the progress reports it made.
fn fetch(url: &str, dest: &Path, checksum: &Checksum, limits: &Limits) -> Downloaded {
    let mut seen = Vec::new();
    let outcome = transfer::to_file(
        url,
        dest,
        checksum,
        limits,
        false,
        &Control::default(),
        &mut |received, total| {
            seen.push((received, total));
        },
    );
    (outcome, seen)
}

/// Each digest reads the same written three ways, prefixed, bare, or in any
/// case, and every other spelling is refused rather than guessed at.
#[test]
fn a_checksum_is_read_in_the_spellings_it_accepts() {
    let hex = digest(BODY);
    let expected = transfer::parse_checksum(&hex).expect("a bare digest is sha256");

    assert_eq!(
        transfer::parse_checksum(&format!("sha256:{hex}")).expect("prefixed"),
        expected,
        "the prefixed spelling names the same digest"
    );
    assert_eq!(
        transfer::parse_checksum(&format!("SHA256:{}", hex.to_uppercase())).expect("uppercase"),
        expected,
        "neither the prefix nor the digits are case sensitive"
    );
    assert_eq!(
        transfer::parse_checksum("   ").expect("blank"),
        Checksum::None,
        "an empty checksum asks for no check"
    );

    let sha1 = digest_sha1(BODY);
    let expected_sha1 = transfer::parse_checksum(&sha1).expect("a bare 40-digit digest is sha1");
    assert_ne!(
        expected_sha1, expected,
        "a sha1 and a sha256 of the same bytes are different checksums"
    );
    assert_eq!(
        transfer::parse_checksum(&format!("sha1:{sha1}")).expect("prefixed"),
        expected_sha1,
        "the prefixed spelling names the same digest"
    );
    assert_eq!(
        transfer::parse_checksum(&format!("SHA1:{}", sha1.to_uppercase())).expect("uppercase"),
        expected_sha1,
        "neither the prefix nor the digits are case sensitive"
    );

    for bad in [
        "sha512:0000",
        "md5:d41d8cd98f00b204e9800998ecf8427e",
        &hex[..63],
        &format!("{hex}0"),
        // A sha1 too short, too long, under the wrong prefix, and a sha256
        // under the sha1 prefix: a length that does not match the algorithm
        // named is a mistyped digest, not a digest of another kind.
        &sha1[..39],
        &format!("{sha1}0"),
        &format!("sha256:{sha1}"),
        &format!("sha1:{hex}"),
        "not a checksum at all",
    ] {
        let err = transfer::parse_checksum(bad).expect_err("refused");
        assert!(
            err.starts_with("unsupported checksum format"),
            "the refusal names the format problem: {err}"
        );
    }
}

/// The whole good path: the bytes arrive, the declared size reaches the
/// progress reports, the checksum verifies, and nothing is left over.
#[test]
fn a_verified_download_lands_at_the_destination() {
    let server = TestServer::start();
    let dir = scratch("verified");
    let dest = dir.join("payload.bin");
    let checksum = transfer::parse_checksum(&format!("sha256:{}", digest(BODY))).expect("parsed");

    let (outcome, seen) = fetch(&server.url("/fixed"), &dest, &checksum, &Limits::default());

    let done = outcome.expect("the transfer completed");
    assert_eq!(done.path, dest);
    assert_eq!(done.received, BODY.len() as u64);
    assert_eq!(done.total, Some(BODY.len() as u64));
    assert_eq!(std::fs::read(&dest).expect("the file"), BODY);
    assert!(
        seen.iter()
            .all(|(_, total)| *total == Some(BODY.len() as u64)),
        "a declared Content-Length reaches every progress report: {seen:?}"
    );
    assert!(temps(&dir).is_empty(), "the temp file was renamed away");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A body the server declared no size for still downloads, and reports no
/// total.
#[test]
fn a_body_with_no_declared_size_reports_no_total() {
    let server = TestServer::start();
    let dir = scratch("nolength");
    let dest = dir.join("payload.bin");

    let (outcome, seen) = fetch(
        &server.url("/nolength"),
        &dest,
        &Checksum::None,
        &Limits::default(),
    );

    let done = outcome.expect("the transfer completed");
    assert_eq!(
        done.total, None,
        "nothing was declared, so nothing is known"
    );
    assert_eq!(done.received, BODY.len() as u64);
    assert_eq!(std::fs::read(&dest).expect("the file"), BODY);
    assert!(
        seen.iter().all(|(_, total)| total.is_none()),
        "no progress report invents a size: {seen:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A mismatching checksum fails the transfer, names both digests, and leaves
/// nothing behind: not the destination, not the temp file.
#[test]
fn a_checksum_mismatch_writes_nothing() {
    let server = TestServer::start();
    let dir = scratch("mismatch");
    let dest = dir.join("payload.bin");
    let checksum = transfer::parse_checksum(&digest(BODY)).expect("parsed");

    let (outcome, _) = fetch(
        &server.url("/mismatch"),
        &dest,
        &checksum,
        &Limits::default(),
    );

    let err = outcome.expect_err("a body that hashes to something else is refused");
    assert!(err.contains("checksum mismatch"), "{err}");
    assert!(err.contains(&digest(BODY)), "the expected digest: {err}");
    assert!(
        err.contains(&digest(OTHER_BODY)),
        "the actual digest: {err}"
    );
    assert!(!dest.exists(), "the destination was never written");
    assert!(temps(&dir).is_empty(), "the temp file was removed");

    let _ = std::fs::remove_dir_all(&dir);
}

/// The same, asked for as a sha1: the digest a launcher's registry publishes
/// is verified in the same pass, and reported in its own spelling.
#[test]
fn a_sha1_download_verifies_and_a_sha1_mismatch_writes_nothing() {
    let server = TestServer::start();
    let dir = scratch("sha1");

    let expected = format!("sha1:{}", digest_sha1(BODY));
    let checksum = transfer::parse_checksum(&expected).expect("parsed");

    let good = dir.join("verified.bin");
    let (outcome, _) = fetch(&server.url("/fixed"), &good, &checksum, &Limits::default());
    outcome.expect("the transfer completed");
    assert_eq!(std::fs::read(&good).expect("the file"), BODY);

    let bad = dir.join("refused.bin");
    let (outcome, _) = fetch(
        &server.url("/mismatch"),
        &bad,
        &checksum,
        &Limits::default(),
    );

    let err = outcome.expect_err("a body that hashes to something else is refused");
    assert!(err.contains("checksum mismatch"), "{err}");
    assert!(
        err.contains(&expected),
        "the expected digest, named as a sha1: {err}"
    );
    assert!(
        err.contains(&format!("sha1:{}", digest_sha1(OTHER_BODY))),
        "the actual digest, named as a sha1: {err}"
    );
    assert!(!bad.exists(), "the destination was never written");
    assert!(temps(&dir).is_empty(), "the temp file was removed");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A failed transfer never replaces what was already at the destination.
#[test]
fn a_failure_leaves_the_previous_file_alone() {
    let server = TestServer::start();
    let dir = scratch("keep");
    let dest = dir.join("payload.bin");
    std::fs::write(&dest, b"the version already there").expect("seed");

    for url in ["/missing", "/mismatch"] {
        let checksum = transfer::parse_checksum(&digest(BODY)).expect("parsed");
        let (outcome, _) = fetch(&server.url(url), &dest, &checksum, &Limits::default());
        assert!(outcome.is_err(), "{url} must fail");
        assert_eq!(
            std::fs::read(&dest).expect("the file"),
            b"the version already there",
            "{url} replaced a file it never downloaded"
        );
        assert!(temps(&dir).is_empty(), "{url} left a temp file");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// A reply that is not 2xx is a failed download, not a downloaded error page.
#[test]
fn a_missing_file_is_a_failure_and_not_a_body() {
    let server = TestServer::start();
    let dir = scratch("missing");
    let dest = dir.join("payload.bin");

    let (outcome, _) = fetch(
        &server.url("/missing"),
        &dest,
        &Checksum::None,
        &Limits::default(),
    );

    let err = outcome.expect_err("404 is a failure");
    assert!(err.contains("HTTP 404"), "the status is named: {err}");
    assert!(!dest.exists(), "the 404 page was not saved as the file");
    assert!(temps(&dir).is_empty(), "the temp file was removed");

    let _ = std::fs::remove_dir_all(&dir);
}

/// `max_bytes` stops a body that is too large. The server declaring the size
/// up front and leaving it out are separate paths, so both are exercised.
#[test]
fn max_bytes_stops_a_body_that_is_too_large() {
    let server = TestServer::start();
    let dir = scratch("cap");
    let limits = Limits {
        timeout_ms: None,
        max_bytes: Some(8),
    };

    for url in ["/fixed", "/nolength"] {
        let dest = dir.join("payload.bin");
        let (outcome, _) = fetch(&server.url(url), &dest, &Checksum::None, &limits);
        let err = outcome.expect_err("a body past the cap is refused");
        assert!(err.contains("max_bytes"), "the setting to raise: {err}");
        assert!(!dest.exists(), "{url} wrote a truncated file");
        assert!(temps(&dir).is_empty(), "{url} left a temp file");
    }

    // The same body inside a cap that fits it downloads whole.
    let dest = dir.join("payload.bin");
    let limits = Limits {
        timeout_ms: None,
        max_bytes: Some(BODY.len() as u64),
    };
    let (outcome, _) = fetch(&server.url("/fixed"), &dest, &Checksum::None, &limits);
    assert!(outcome.is_ok(), "a body of exactly the cap downloads");
    assert_eq!(std::fs::read(&dest).expect("the file"), BODY);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A destination under directories that do not exist yet is created on the
/// way, so a script names where it wants the file rather than building the
/// tree first.
#[test]
fn a_destination_under_a_missing_directory_is_created() {
    let server = TestServer::start();
    let dir = scratch("nested");
    let dest = dir.join("cache/images/payload.bin");

    let (outcome, _) = fetch(
        &server.url("/fixed"),
        &dest,
        &Checksum::None,
        &Limits::default(),
    );

    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(std::fs::read(&dest).expect("the file"), BODY);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A slow body reports progress more than once, and the running count only
/// ever grows.
#[test]
fn progress_climbs_while_a_slow_body_arrives() {
    let server = TestServer::start();
    let dir = scratch("drip");
    let dest = dir.join("payload.bin");

    let (outcome, seen) = fetch(
        &server.url("/drip"),
        &dest,
        &Checksum::None,
        &Limits::default(),
    );

    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        seen.len() > 1,
        "a body arriving in pieces reports more than once: {seen:?}"
    );
    assert!(
        seen.windows(2).all(|w| w[0].0 < w[1].0),
        "the running count only grows: {seen:?}"
    );
    assert_eq!(seen.last().map(|(n, _)| *n), Some(BODY.len() as u64));

    let _ = std::fs::remove_dir_all(&dir);
}

/// `timeout_ms` is an idle limit on the body as well as a bound on the reply
/// starting: a body that stops arriving fails once the setting has passed
/// with nothing read, and a body that keeps arriving finishes even when the
/// whole of it takes longer than the setting.
#[test]
fn timeout_ms_fails_a_quiet_body_and_never_a_steady_one() {
    let server = TestServer::start();
    let dir = scratch("timeout");
    let timeout = DRIP_PAUSE * 4;
    let limits = Limits {
        timeout_ms: Some(timeout.as_millis() as u64),
        max_bytes: None,
    };

    let dest = dir.join("stalled.bin");
    let started = std::time::Instant::now();
    let (outcome, _) = fetch(&server.url("/stall"), &dest, &Checksum::None, &limits);
    let err = outcome.expect_err("a body that goes quiet past the timeout fails");
    assert!(err.contains("timeout"), "{err}");
    assert!(
        started.elapsed() < STALL,
        "the stall was waited out rather than timed out: {err}"
    );
    assert!(!dest.exists(), "a stalled body wrote a file");

    let dest = dir.join("steady.bin");
    let started = std::time::Instant::now();
    let (outcome, _) = fetch(&server.url("/drip"), &dest, &Checksum::None, &limits);
    assert!(
        outcome.is_ok(),
        "a steady body is never cut off: {outcome:?}"
    );
    assert!(
        started.elapsed() > timeout,
        "the steady body has to outlast the timeout for this to prove anything"
    );
    assert_eq!(std::fs::read(&dest).expect("the file"), BODY);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A cancel reaches a transfer stuck on a server that has gone quiet with no
/// timeout configured: the transfer fails with the cancel's own message well
/// before the stall ends, and leaves no file and no temp behind.
#[test]
fn a_cancel_ends_a_transfer_waiting_on_a_quiet_server() {
    let server = TestServer::start();
    let dir = scratch("cancel");
    let dest = dir.join("stalled.bin");
    let control = Control::default();
    let canceller = {
        let control = control.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            control.cancel()
        })
    };
    let started = std::time::Instant::now();
    let outcome = transfer::to_file(
        &server.url("/stall"),
        &dest,
        &Checksum::None,
        &Limits::default(),
        false,
        &control,
        &mut |_, _| {},
    );
    assert!(canceller.join().unwrap(), "the transfer was still running");
    assert_eq!(outcome.expect_err("a cancelled transfer fails"), CANCELLED);
    assert!(
        started.elapsed() < STALL,
        "the stall was waited out instead of cancelled"
    );
    assert!(!dest.exists(), "a cancelled transfer wrote a file");
    assert!(temps(&dir).is_empty(), "the temp file was left behind");
    assert!(!control.finish(), "a cancelled transfer cannot also finish");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A request reads its reply into memory: a header the server sent twice
/// comes back as one, its values joined; a method no request can carry, and a
/// body past `max_bytes`, fail it with the URL named.
#[test]
fn a_request_joins_repeated_headers_and_refuses_what_it_cannot_send_or_hold() {
    let server = TestServer::start();
    let none = Limits {
        timeout_ms: None,
        max_bytes: None,
    };
    let url = server.url("/twice");
    let reply = transfer::fetch(&url, "get", &[], "", &none, &Control::default())
        .expect("the reply arrives");
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, "ok");
    let twice: Vec<_> = reply
        .headers
        .iter()
        .filter(|(n, _)| n == "x-twice")
        .collect();
    assert_eq!(twice, [&("x-twice".to_owned(), "a, b".to_owned())]);

    let error = transfer::fetch(&url, "NO SPACES", &[], "", &none, &Control::default())
        .expect_err("a method with a space is no method");
    assert!(error.contains(&url), "{error}");

    let small = Limits {
        timeout_ms: None,
        max_bytes: Some(4),
    };
    let fixed = server.url("/fixed");
    let error = transfer::fetch(&fixed, "GET", &[], "", &small, &Control::default())
        .expect_err("a body past the cap is refused");
    assert!(error.contains(&fixed), "{error}");
}

/// Download one URL as a resuming transfer.
fn fetch_resuming(url: &str, dest: &Path, checksum: &Checksum) -> Result<Transferred, String> {
    transfer::to_file(
        url,
        dest,
        checksum,
        &Limits::default(),
        true,
        &Control::default(),
        &mut |_, _| {},
    )
}

/// A resuming transfer that is cut off keeps what arrived, and the next one
/// asks for the rest: `/flaky` cuts every request that has no `Range`, so
/// only a ranged second attempt can finish. The checksum covers the whole
/// file, kept bytes included.
#[test]
fn a_cut_transfer_resumes_from_its_partial_file() {
    let server = TestServer::start();
    let dir = scratch("resume-cut");
    let dest = dir.join("body.bin");
    let partial = transfer::partial_path(&dest).expect("partial path");
    let checksum = transfer::parse_checksum(&digest(BODY)).expect("parsed");

    fetch_resuming(&server.url("/flaky"), &dest, &checksum).expect_err("the body is cut short");
    assert!(!dest.exists(), "a cut transfer wrote the destination");
    assert_eq!(
        std::fs::read(&partial).expect("the partial file is kept"),
        &BODY[..BODY.len() / 2]
    );

    let done = fetch_resuming(&server.url("/flaky"), &dest, &checksum).expect("the rest arrives");
    assert_eq!(done.received, BODY.len() as u64);
    assert_eq!(done.total, Some(BODY.len() as u64));
    assert_eq!(std::fs::read(&dest).expect("the file"), BODY);
    assert!(!partial.exists(), "the partial became the destination");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Without `resume` the same cut leaves nothing behind.
#[test]
fn a_cut_transfer_that_does_not_resume_keeps_nothing() {
    let server = TestServer::start();
    let dir = scratch("resume-off");
    let dest = dir.join("body.bin");

    let (outcome, _) = fetch(
        &server.url("/flaky"),
        &dest,
        &Checksum::None,
        &Limits::default(),
    );
    outcome.expect_err("the body is cut short");
    assert!(temps(&dir).is_empty(), "the temp file was left behind");
    assert!(!transfer::partial_path(&dest).unwrap().exists());

    let _ = std::fs::remove_dir_all(&dir);
}

/// A server that ignores `Range` answers 200 with the whole body, and the
/// partial is started over rather than appended to.
#[test]
fn a_server_without_ranges_sends_the_whole_file_again() {
    let server = TestServer::start();
    let dir = scratch("resume-norange");
    let dest = dir.join("body.bin");
    let partial = transfer::partial_path(&dest).unwrap();
    std::fs::write(&partial, b"stale bytes").unwrap();

    let done = fetch_resuming(&server.url("/fixed"), &dest, &Checksum::None).expect("downloads");
    assert_eq!(done.received, BODY.len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), BODY);
    assert!(!partial.exists());

    let _ = std::fs::remove_dir_all(&dir);
}

/// A partial as long as the file or longer gets a 416, and the transfer starts
/// over with a plain request.
#[test]
fn a_partial_past_the_end_starts_over() {
    let server = TestServer::start();
    let dir = scratch("resume-416");
    let dest = dir.join("body.bin");
    let partial = transfer::partial_path(&dest).unwrap();
    std::fs::write(&partial, vec![b'x'; BODY.len() + 10]).unwrap();

    fetch_resuming(&server.url("/ranged"), &dest, &Checksum::None).expect("downloads");
    assert_eq!(std::fs::read(&dest).unwrap(), BODY);

    let _ = std::fs::remove_dir_all(&dir);
}

/// Kept bytes that do not match the file fail the checksum once, and the
/// partial goes with them, so the next attempt starts clean.
#[test]
fn a_resumed_file_that_fails_its_checksum_drops_the_partial() {
    let server = TestServer::start();
    let dir = scratch("resume-mismatch");
    let dest = dir.join("body.bin");
    let partial = transfer::partial_path(&dest).unwrap();
    let checksum = transfer::parse_checksum(&digest(BODY)).expect("parsed");
    std::fs::write(&partial, b"XXXX").unwrap();

    let failure = fetch_resuming(&server.url("/ranged"), &dest, &checksum)
        .expect_err("the kept bytes are wrong");
    assert!(failure.contains("checksum mismatch"), "{failure}");
    assert!(
        !partial.exists(),
        "a partial that failed its checksum was kept"
    );
    assert!(!dest.exists());

    fetch_resuming(&server.url("/ranged"), &dest, &checksum).expect("a clean retry");
    assert_eq!(std::fs::read(&dest).unwrap(), BODY);

    let _ = std::fs::remove_dir_all(&dir);
}

/// A cancelled resuming transfer keeps what arrived, so it can pick up later.
#[test]
fn a_cancelled_resuming_transfer_keeps_its_partial() {
    let server = TestServer::start();
    let dir = scratch("resume-cancel");
    let dest = dir.join("stalled.bin");
    let control = Control::default();
    let canceller = {
        let control = control.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            control.cancel()
        })
    };
    let outcome = transfer::to_file(
        &server.url("/stall"),
        &dest,
        &Checksum::None,
        &Limits::default(),
        true,
        &control,
        &mut |_, _| {},
    );
    assert!(canceller.join().unwrap(), "the transfer was still running");
    assert_eq!(outcome.expect_err("a cancelled transfer fails"), CANCELLED);
    assert!(!dest.exists());
    assert_eq!(
        std::fs::read(transfer::partial_path(&dest).unwrap()).expect("kept"),
        &BODY[..4]
    );

    let _ = std::fs::remove_dir_all(&dir);
}
