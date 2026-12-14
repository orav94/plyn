//! Chunked trailer parsing and drain_available's partial-chunk/partial-trailer behavior.

use super::*;
#[allow(unused_imports)]
use super::test_support::*;
use plx_base::testnet::{accept_client, CLIENT_WAIT};

#[test]
fn drain_available_returns_immediately_when_the_body_is_already_done() {
    with_keepalive_listener(
        |port, _, _| {
            let host = std::ffi::CString::new("127.0.0.1").unwrap();
            let path = std::ffi::CString::new("/seg").unwrap();
            let mut hs = http_stream_boxed();
            assert_eq!(
                http_open(
                    &mut *hs,
                    host.as_ptr(),
                    port as c_int,
                    path.as_ptr(),
                    std::ptr::null(),
                    "GET",
                ),
                0
            );
            drain_body(&mut *hs);
            let started = std::time::Instant::now();
            let mut dst = [0u8; 32];
            let n = http_drain_available(&mut *hs, &mut dst);
            assert!(n <= 0);
            assert!(
                started.elapsed() < std::time::Duration::from_millis(200),
                "drain must not wait out SO_RCVTIMEO on an already-finished body"
            );
            http_close(&mut *hs);
        },
        b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nABCDEFGH",
    );
}

#[test]
fn named_chunked_trailers_reuse_one_accept() {
    with_keepalive_listener(
        |port, accepts, requests| {
            let host = std::ffi::CString::new("127.0.0.1").unwrap();
            let path = std::ffi::CString::new("/seg").unwrap();
            let mut hs = http_stream_boxed();
            assert_eq!(
                http_open(
                    &mut *hs,
                    host.as_ptr(),
                    port as c_int,
                    path.as_ptr(),
                    std::ptr::null(),
                    "GET",
                ),
                0
            );
            drain_body(&mut *hs);
            assert_eq!(
                http_open(
                    &mut *hs,
                    host.as_ptr(),
                    port as c_int,
                    path.as_ptr(),
                    std::ptr::null(),
                    "GET",
                ),
                0
            );
            drain_body(&mut *hs);
            assert_eq!(accepts.load(std::sync::atomic::Ordering::Acquire), 1);
            assert_eq!(requests.load(std::sync::atomic::Ordering::Acquire), 2);
            http_close(&mut *hs);
        },
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nABCDEFGH\r\n0\r\nExpires: never\r\n\r\n",
    );
}

#[test]
fn incomplete_chunked_trailers_do_not_reuse_the_fd() {
    use std::io::{Read, Write};
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = srv.local_addr().unwrap().port();
    let accepts = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|sc| {
        sc.spawn(|| {
            for _ in 0..2 {
                let (mut s, _) = accept_client(&srv, CLIENT_WAIT);
                let _ = s.set_read_timeout(Some(CLIENT_WAIT));
                accepts.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nABCDEFGH\r\n0\r\nFoo: ",
                );
                let _ = s.shutdown(std::net::Shutdown::Write);
            }
        });
        let host = std::ffi::CString::new("127.0.0.1").unwrap();
        let path = std::ffi::CString::new("/seg").unwrap();
        let mut hs = http_stream_boxed();
        assert_eq!(
            http_open(
                &mut *hs,
                host.as_ptr(),
                port as c_int,
                path.as_ptr(),
                std::ptr::null(),
                "GET",
            ),
            0
        );
        drain_body(&mut *hs);
        let second = http_open(
            &mut *hs,
            host.as_ptr(),
            port as c_int,
            path.as_ptr(),
            std::ptr::null(),
            "GET",
        );
        assert_eq!(
            second, 0,
            "a poisoned keep-alive must redial, not parse trailers"
        );
        drain_body(&mut *hs);
        assert_eq!(
            accepts.load(std::sync::atomic::Ordering::Acquire),
            2,
            "incomplete trailers must not reuse the fd"
        );
        http_close(&mut *hs);
    });
}

#[test]
fn chunked_drain_completes_trailers_split_across_two_writes() {
    use std::io::{Read, Write};
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = srv.local_addr().unwrap().port();
    let accepts = std::sync::atomic::AtomicUsize::new(0);
    let first_drain = std::sync::Barrier::new(2);
    std::thread::scope(|sc| {
        sc.spawn(|| {
            let (mut s, _) = accept_client(&srv, CLIENT_WAIT);
            let _ = s.set_read_timeout(Some(CLIENT_WAIT));
            accepts.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nABCDEFGH\r\n0\r\nFoo: ",
            );
            first_drain.wait();
            let _ = s.write_all(b"bar\r\n\r\n");
            let _ = s.read(&mut buf);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nABCDEFGH\r\n0\r\n\r\n",
            );
        });
        let host = std::ffi::CString::new("127.0.0.1").unwrap();
        let path = std::ffi::CString::new("/seg").unwrap();
        let mut hs = http_stream_boxed();
        assert_eq!(
            http_open(
                &mut *hs,
                host.as_ptr(),
                port as c_int,
                path.as_ptr(),
                std::ptr::null(),
                "GET",
            ),
            0
        );
        let mut body = [0u8; 8];
        assert_eq!(http_read(&mut *hs, body.as_mut_ptr(), 8), 8);
        let started = std::time::Instant::now();
        let mut dst = [0u8; 32];
        let n = http_drain_available(&mut *hs, &mut dst);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(200),
            "drain must not wait out SO_RCVTIMEO on a partial trailer"
        );
        assert!(n <= 0);
        assert!(
            !http_body_done(&mut *hs),
            "a split trailer must not mark the body done before the rest arrives"
        );
        first_drain.wait();
        let started = std::time::Instant::now();
        while !http_body_done(&mut *hs) {
            assert!(
                started.elapsed() < std::time::Duration::from_millis(200),
                "the second trailer fragment must complete without a blocking recv"
            );
            let n = http_drain_available(&mut *hs, &mut dst);
            assert!(n >= 0, "split trailers are not a transport error");
            if n == 0 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        assert_eq!(
            http_open(
                &mut *hs,
                host.as_ptr(),
                port as c_int,
                path.as_ptr(),
                std::ptr::null(),
                "GET",
            ),
            0
        );
        drain_body(&mut *hs);
        assert_eq!(
            accepts.load(std::sync::atomic::Ordering::Acquire),
            1,
            "trailers split across two writes must still reuse the fd"
        );
        http_close(&mut *hs);
    });
}

#[test]
fn chunked_drain_completes_trailers_split_after_field_before_blank_line() {
    use std::io::{Read, Write};
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = srv.local_addr().unwrap().port();
    let accepts = std::sync::atomic::AtomicUsize::new(0);
    let first_drain = std::sync::Barrier::new(2);
    std::thread::scope(|sc| {
        sc.spawn(|| {
            let (mut s, _) = accept_client(&srv, CLIENT_WAIT);
            let _ = s.set_read_timeout(Some(CLIENT_WAIT));
            accepts.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nABCDEFGH\r\n0\r\nFoo: bar",
            );
            first_drain.wait();
            let _ = s.write_all(b"\r\n\r\n");
            let _ = s.read(&mut buf);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nABCDEFGH\r\n0\r\n\r\n",
            );
        });
        let host = std::ffi::CString::new("127.0.0.1").unwrap();
        let path = std::ffi::CString::new("/seg").unwrap();
        let mut hs = http_stream_boxed();
        assert_eq!(
            http_open(
                &mut *hs,
                host.as_ptr(),
                port as c_int,
                path.as_ptr(),
                std::ptr::null(),
                "GET",
            ),
            0
        );
        let mut body = [0u8; 8];
        assert_eq!(http_read(&mut *hs, body.as_mut_ptr(), 8), 8);
        let started = std::time::Instant::now();
        let mut dst = [0u8; 32];
        let n = http_drain_available(&mut *hs, &mut dst);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(200),
            "drain must not wait out SO_RCVTIMEO on a partial trailer"
        );
        assert!(n <= 0);
        assert!(
            !http_body_done(&mut *hs),
            "splitting after Foo: bar and before the blank line must not finish the body"
        );
        first_drain.wait();
        let started = std::time::Instant::now();
        while !http_body_done(&mut *hs) {
            assert!(
                started.elapsed() < std::time::Duration::from_millis(200),
                "the blank-line fragment must complete without a blocking recv"
            );
            let n = http_drain_available(&mut *hs, &mut dst);
            assert!(n >= 0, "split trailers are not a transport error");
            if n == 0 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        assert_eq!(
            http_open(
                &mut *hs,
                host.as_ptr(),
                port as c_int,
                path.as_ptr(),
                std::ptr::null(),
                "GET",
            ),
            0
        );
        drain_body(&mut *hs);
        assert_eq!(
            accepts.load(std::sync::atomic::Ordering::Acquire),
            1,
            "a trailer split after the field must still reuse the fd"
        );
        http_close(&mut *hs);
    });
}

#[test]
fn chunked_drain_returns_immediately_when_the_peer_stalls_after_a_partial_chunk() {
    use std::io::{Read, Write};
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = srv.local_addr().unwrap().port();
    let ready = std::sync::Barrier::new(2);
    std::thread::scope(|sc| {
        sc.spawn(|| {
            let (mut s, _) = accept_client(&srv, CLIENT_WAIT);
            let _ = s.set_read_timeout(Some(CLIENT_WAIT));
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ =
                s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nABCD");
            ready.wait();
            std::thread::sleep(std::time::Duration::from_millis(400));
        });
        let host = std::ffi::CString::new("127.0.0.1").unwrap();
        let path = std::ffi::CString::new("/seg").unwrap();
        let mut hs = http_stream_boxed();
        assert_eq!(
            http_open(
                &mut *hs,
                host.as_ptr(),
                port as c_int,
                path.as_ptr(),
                std::ptr::null(),
                "GET",
            ),
            0
        );
        ready.wait();
        let started = std::time::Instant::now();
        let mut dst = [0u8; 32];
        let n = http_drain_available(&mut *hs, &mut dst);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(200),
            "drain must not wait out SO_RCVTIMEO on a stalled chunked body"
        );
        assert!(n >= 0);
        http_close(&mut *hs);
    });
}

#[test]
fn chunked_drain_does_not_block_waiting_for_the_next_size_line() {
    use std::io::{Read, Write};
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = srv.local_addr().unwrap().port();
    std::thread::scope(|sc| {
        sc.spawn(|| {
            let (mut s, _) = accept_client(&srv, CLIENT_WAIT);
            let _ = s.set_read_timeout(Some(CLIENT_WAIT));
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nABCDEFGH\r\n",
            );
            std::thread::sleep(std::time::Duration::from_millis(400));
        });
        let host = std::ffi::CString::new("127.0.0.1").unwrap();
        let path = std::ffi::CString::new("/seg").unwrap();
        let mut hs = http_stream_boxed();
        assert_eq!(
            http_open(
                &mut *hs,
                host.as_ptr(),
                port as c_int,
                path.as_ptr(),
                std::ptr::null(),
                "GET",
            ),
            0
        );
        let mut body = [0u8; 8];
        let got = http_read(&mut *hs, body.as_mut_ptr(), 8);
        assert_eq!(got, 8);
        let started = std::time::Instant::now();
        let mut dst = [0u8; 32];
        let n = http_drain_available(&mut *hs, &mut dst);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(200),
            "drain must not block for the next chunk-size line"
        );
        assert!(n <= 0);
        http_close(&mut *hs);
    });
}

#[test]
fn mid_body_eof_is_a_transport_error() {
    use std::io::{Read, Write};
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = srv.local_addr().unwrap().port();
    std::thread::scope(|sc| {
        sc.spawn(|| {
            let (mut s, _) = accept_client(&srv, CLIENT_WAIT);
            let _ = s.set_read_timeout(Some(CLIENT_WAIT));
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\nABCDEFGH");
            let _ = s.shutdown(std::net::Shutdown::Write);
        });
        let host = std::ffi::CString::new("127.0.0.1").unwrap();
        let path = std::ffi::CString::new("/seg").unwrap();
        let mut hs = http_stream_boxed();
        assert_eq!(
            http_open(
                &mut *hs,
                host.as_ptr(),
                port as c_int,
                path.as_ptr(),
                std::ptr::null(),
                "GET",
            ),
            0
        );
        let mut buf = [0u8; 16];
        let n = http_read(&mut *hs, buf.as_mut_ptr(), 8);
        assert_eq!(n, 8);
        let n = http_read(&mut *hs, buf.as_mut_ptr(), 8);
        assert!(n < 0, "peer FIN before Content-Length is not clean EOF");
        http_close(&mut *hs);
    });
}

#[test]
fn drain_mid_body_eof_is_a_transport_error() {
    use std::io::{Read, Write};
    let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = srv.local_addr().unwrap().port();
    std::thread::scope(|sc| {
        sc.spawn(|| {
            let (mut s, _) = accept_client(&srv, CLIENT_WAIT);
            let _ = s.set_read_timeout(Some(CLIENT_WAIT));
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\nABCDEFGH");
            let _ = s.shutdown(std::net::Shutdown::Write);
        });
        let host = std::ffi::CString::new("127.0.0.1").unwrap();
        let path = std::ffi::CString::new("/seg").unwrap();
        let mut hs = http_stream_boxed();
        assert_eq!(
            http_open(
                &mut *hs,
                host.as_ptr(),
                port as c_int,
                path.as_ptr(),
                std::ptr::null(),
                "GET",
            ),
            0
        );
        let mut dst = [0u8; 32];
        let mut got = 0i32;
        let started = std::time::Instant::now();
        while started.elapsed() < std::time::Duration::from_millis(200) {
            let n = http_drain_available(&mut *hs, &mut dst);
            if n < 0 {
                assert!(got > 0, "FIN must not hide the bytes already in buf");
                http_close(&mut *hs);
                return;
            }
            got += n;
        }
        panic!("park-time mid-body FIN must surface as a drain error, not idle-done");
    });
}

/// A keep-alive chunked response whose last chunk the drain has already consumed is finished: a
/// blocking read after it is the clean end of the body, answered at once. It used to parse chunk
/// framing off the finished response, wait out the socket's idle bound on the connection the server
/// keeps open, and fail as a transport error (`EAGAIN`) at the very end of a live stream.
#[test]
fn a_read_after_the_drain_consumed_the_last_chunk_is_a_clean_end() {
    with_keepalive_listener(
        |port, _, _| {
            let host = std::ffi::CString::new("127.0.0.1").unwrap();
            let path = std::ffi::CString::new("/live").unwrap();
            let mut hs = http_stream_boxed();
            assert_eq!(
                http_open(&mut *hs, host.as_ptr(), port as c_int, path.as_ptr(), std::ptr::null(), "GET"),
                0
            );
            drain_body(&mut *hs);
            assert!(http_body_done(&*hs), "the drain consumed the terminating chunk");
            let started = std::time::Instant::now();
            let mut dst = [0u8; 32];
            let wake = Some(started + std::time::Duration::from_millis(300));
            let n = http_read_until(&mut *hs, dst.as_mut_ptr(), dst.len() as c_int, wake, &mut NoCheckpoint);
            assert_eq!(n, 0, "a finished body reads as end of stream");
            assert!(started.elapsed() < std::time::Duration::from_millis(200), "and does not wait on the open socket");
            http_close(&mut *hs);
        },
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\nABCDEFGH\r\n0\r\n\r\n",
    );
}

#[test]
fn http_body_early_hints_are_followed_by_the_final_response() {
    let (port, server) = one_shot_server(
        b"HTTP/1.1 103 Early Hints\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec(),
    );
    let (mut hs, opened) = open_against(port);
    let status = hs_status(&*hs);
    let mut bytes = [0; 2];
    let n = http_read(&mut *hs, bytes.as_mut_ptr(), 2);
    http_close(&mut *hs);
    server.join().unwrap();
    assert_eq!((opened, status, n, bytes), (0, 200, 2, *b"ok"));
}

#[test]
fn http_body_blocking_read_rejects_a_cut_at_a_chunk_boundary() {
    let (port, server) = one_shot_server(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nABCD\r\n".to_vec(),
    );
    let (mut hs, opened) = open_against(port);
    assert_eq!(opened, 0);
    let mut bytes = [0; 4];
    assert_eq!(http_read(&mut *hs, bytes.as_mut_ptr(), 4), 4);
    assert_eq!(&bytes, b"ABCD");
    let end = http_read(&mut *hs, bytes.as_mut_ptr(), 4);
    http_close(&mut *hs);
    server.join().unwrap();
    assert!(end < 0, "missing final chunk returned {end}");
}

#[test]
fn http_body_interim_responses_are_bounded_and_never_the_final_status() {
    for (reply, expected) in [
        ("HTTP/1.1 100 Continue\r\n\r\n".repeat(9) + "HTTP/1.1 200 OK\r\n\r\n", 0),
        ("HTTP/1.1 103 Early Hints\r\n\r\n".to_owned(), 0),
        ("HTTP/1.1 101 Switching Protocols\r\n\r\n".to_owned(), 101),
    ] {
        let (port, server) = one_shot_server(reply.into_bytes());
        let (mut hs, opened) = open_against(port);
        http_close(&mut *hs);
        server.join().unwrap();
        assert_eq!((opened, hs_status(&*hs)), (-1, expected));
    }
}

#[test]
fn http_body_chunk_size_requires_a_complete_bounded_line() {
    let rejected = ["00000000000000000\r\n\r\n", "8000000000000000\r\n\r\n", "0", "0;ext"].map(|size| {
        let (port, server) = one_shot_server(
            format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{size}").into_bytes(),
        );
        let (mut hs, opened) = open_against(port);
        assert_eq!(opened, 0);
        let mut byte = 0;
        let n = http_read(&mut *hs, &mut byte, 1);
        http_close(&mut *hs);
        server.join().unwrap();
        n < 0
    });
    assert_eq!(rejected, [true; 4], "17 digits, overflow, cut zero, cut extension");
}

#[test]
fn a_chunked_trailer_wait_survives_a_deadline_or_checkpoint_stop() {
    use plx_base::checkpoint::TestCheckpoint;
    use std::io::{Read, Write};
    use std::time::Duration;

    for stop in [false, true] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (resume, wait) = std::sync::mpsc::channel();
        let server = plx_base::testnet::serve_once(listener, CLIENT_WAIT, move |mut socket| {
            socket.set_read_timeout(Some(CLIENT_WAIT)).unwrap();
            let _ = socket.read(&mut [0; 2048]).unwrap();
            socket.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nABCD\r\n0\r\n",
            ).unwrap();
            // Hold the terminator until the client has actually interrupted its wait.
            wait.recv_timeout(CLIENT_WAIT).unwrap();
            socket.write_all(b"\r\n").unwrap();
        });
        let (mut hs, opened) = open_against(port);
        assert_eq!(opened, 0);
        let mut buf = [0; 4];
        assert_eq!(http_read(&mut *hs, buf.as_mut_ptr(), 4), 4);
        assert_eq!(&buf, b"ABCD");
        let slice = Duration::from_millis(50);
        if stop {
            let mut checkpoint = TestCheckpoint::stopping_after(0, slice);
            assert_eq!(http_read_until(&mut *hs, buf.as_mut_ptr(), 4, None, &mut checkpoint), HTTP_READ_STOPPED);
        } else {
            assert_eq!(
                http_read_until(&mut *hs, buf.as_mut_ptr(), 4, Some(Instant::now() + slice), &mut NoCheckpoint),
                HTTP_READ_DEADLINE,
            );
        }
        assert!(!http_body_done(&*hs));
        resume.send(()).unwrap();
        let end = http_read(&mut *hs, buf.as_mut_ptr(), 4);
        let done = http_body_done(&*hs);
        http_close(&mut *hs);
        server.join().unwrap();
        assert_eq!((end, done), (0, true), "stop={stop}");
    }
}

#[test]
fn chunk_size_wait_preserves_digits_and_extensions_across_interruptions() {
    use plx_base::checkpoint::TestCheckpoint;
    use std::io::{Read, Write};
    use std::time::Duration;

    for (prefix, suffix, stop) in [
        ("1", "0\r\n", false),
        ("1", "0\r\n", true),
        ("10;name=", "abc\r\n", true),
        ("10\r", "\n", false),
    ] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (resume, wait) = std::sync::mpsc::channel();
        let server = plx_base::testnet::serve_once(listener, CLIENT_WAIT, move |mut socket| {
            socket.set_read_timeout(Some(CLIENT_WAIT)).unwrap();
            let _ = socket.read(&mut [0; 2048]).unwrap();
            let head = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{prefix}");
            socket.write_all(head.as_bytes()).unwrap();
            wait.recv_timeout(CLIENT_WAIT).unwrap();
            let tail = format!("{suffix}0123456789ABCDEF\r\n0\r\n\r\n");
            socket.write_all(tail.as_bytes()).unwrap();
        });
        let (mut hs, opened) = open_against(port);
        assert_eq!(opened, 0);
        let mut buf = [0; 16];
        let slice = Duration::from_millis(50);
        if stop {
            let mut checkpoint = TestCheckpoint::stopping_after(0, slice);
            assert_eq!(http_read_until(&mut *hs, buf.as_mut_ptr(), 16, None, &mut checkpoint), HTTP_READ_STOPPED);
        } else {
            let until = Some(Instant::now() + slice);
            assert_eq!(http_read_until(&mut *hs, buf.as_mut_ptr(), 16, until, &mut NoCheckpoint), HTTP_READ_DEADLINE);
        }
        assert!(!http_body_done(&*hs));
        resume.send(()).unwrap();
        server.join().unwrap();
        let n = http_read(&mut *hs, buf.as_mut_ptr(), 16);
        let end = http_read(&mut *hs, buf.as_mut_ptr(), 16);
        let done = http_body_done(&*hs);
        http_close(&mut *hs);
        assert_eq!(n, 16, "prefix={prefix:?} stop={stop}");
        assert_eq!(&buf, b"0123456789ABCDEF");
        assert_eq!((end, done), (0, true));
    }
}

#[test]
fn chunk_size_wait_can_resume_in_drain_with_only_line_endings_left() {
    use std::io::{Read, Write};
    use std::time::Duration;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (resume, wait) = std::sync::mpsc::channel();
    let server = plx_base::testnet::serve_once(listener, CLIENT_WAIT, move |mut socket| {
        socket.set_read_timeout(Some(CLIENT_WAIT)).unwrap();
        let _ = socket.read(&mut [0; 2048]).unwrap();
        socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r").unwrap();
        wait.recv_timeout(CLIENT_WAIT).unwrap();
        socket.write_all(b"\n\r\n").unwrap();
    });
    let (mut hs, opened) = open_against(port);
    assert_eq!(opened, 0);
    let mut buf = [0; 1];
    let until = Some(Instant::now() + Duration::from_millis(50));
    assert_eq!(http_read_until(&mut *hs, buf.as_mut_ptr(), 1, until, &mut NoCheckpoint), HTTP_READ_DEADLINE);
    resume.send(()).unwrap();
    server.join().unwrap();
    let n = http_drain_available(&mut *hs, &mut buf);
    let done = http_body_done(&*hs);
    http_close(&mut *hs);
    assert_eq!((n, done), (0, true));
}
