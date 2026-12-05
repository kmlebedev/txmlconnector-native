//! Port of `native/session/inquireut.go`: RQ_INQUIRE_UT, the margin template request (D:
//! FUN_1803dc4e0; S on production 2026-11-05).
//!
//! The chunks are assembled and the document is inflated with Go's `compress/zlib` semantics
//! ([`crate::zlib`]); [`Conn::inquire_ut_compressed`] returns the document before the inflate.

use tokio::io::{AsyncRead, AsyncWrite};

use super::login::Conn;
use crate::wire::{Reader, Writer};
use crate::{Error, Result};

/// RQ_INQUIRE_UT.
pub(crate) const RQ_INQUIRE_UT: u8 = 152;

/// The largest inflated or compressed margin template accepted (64 MiB; S: 991306 bytes on
/// production). Go has no bound; this one keeps a hostile reply from allocating without limit.
pub(crate) const MAX_DOCUMENT: i32 = 64 << 20;

/// The compressed margin template and the inflated size the server announced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InquireUtDocument {
    /// The assembled zlib stream.
    pub(crate) compressed: Vec<u8>,
    /// The inflated size from the chunk header.
    pub(crate) inflated_size: i32,
}

/// B category, L offset into the compressed document.
pub(crate) fn inquire_ut_payload(category: u8, offset: i32) -> Vec<u8> {
    let mut w = Writer::new();
    w.byte(category);
    w.int32(offset);
    w.into_bytes()
}

fn header(e: crate::wire::Error) -> Error {
    Error::from(e).context("RQ_INQUIRE_UT header")
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Conn<S> {
    /// Fetches the margin template of a union category and inflates it. The reply is
    /// B, L inflated size, L compressed size, L chunk size, chunk; the client asks again from
    /// the next offset until the compressed document is complete, then inflates it (zlib). S:
    /// category 18, chunks of 65496 and 40186 bytes, 991306 bytes of CP1251 XML.
    pub(crate) async fn inquire_ut(&mut self, category: u8) -> Result<Vec<u8>> {
        let doc = self.inquire_ut_compressed(category).await?;
        // Stop one byte past the announced size: a longer document fails the size check below
        // without inflating the rest.
        let limit = doc.inflated_size as usize + 1;
        let inflated = crate::zlib::inflate(&doc.compressed, Some(limit))
            .map_err(|f| Error::Protocol(f.error.to_string()).context("RQ_INQUIRE_UT inflate"))?;
        // Go compares int32(len(doc)) with the announced size.
        if inflated.data.len() as i32 != doc.inflated_size {
            return Err(Error::Protocol(format!(
                "inflated {} bytes, header says {}",
                inflated.data.len() as i32,
                doc.inflated_size
            ))
            .context("RQ_INQUIRE_UT"));
        }
        Ok(inflated.data)
    }

    /// The chunk loop of `InquireUT` without the inflate step.
    pub(crate) async fn inquire_ut_compressed(
        &mut self,
        category: u8,
    ) -> Result<InquireUtDocument> {
        let mut compressed: Vec<u8> = Vec::new();
        loop {
            let reply = self
                .request(
                    RQ_INQUIRE_UT,
                    &inquire_ut_payload(category, compressed.len() as i32),
                )
                .await
                .map_err(|e| e.context("RQ_INQUIRE_UT"))?;
            let mut r = Reader::new(&reply);
            r.byte().map_err(header)?;
            let full = r.int32().map_err(header)?;
            let total = r.int32().map_err(header)?;
            let n = r.int32().map_err(header)?;
            if !(0..=MAX_DOCUMENT).contains(&full) {
                return Err(
                    Error::Protocol(format!("inflated size {full} is out of range"))
                        .context("RQ_INQUIRE_UT"),
                );
            }
            if total > MAX_DOCUMENT {
                return Err(
                    Error::Protocol(format!("compressed size {total} is out of range"))
                        .context("RQ_INQUIRE_UT"),
                );
            }
            if n <= 0 || total <= 0 {
                return Err(Error::Protocol(format!("empty chunk (total {total})"))
                    .context("RQ_INQUIRE_UT"));
            }
            let chunk = r
                .raw(n as usize)
                .map_err(|e| Error::from(e).context("RQ_INQUIRE_UT chunk"))?;
            compressed.extend_from_slice(chunk);
            if compressed.len() as i64 >= i64::from(total) {
                return Ok(InquireUtDocument {
                    compressed,
                    inflated_size: full,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::duplex;

    use super::super::testsupport::*;
    use super::*;
    use crate::session::login::Conn;
    use crate::wire::{KIND_REPLY, Keys, Reader, Writer};

    /// S (production 2026-11-05): category 18 asks "1200", then "1282fd0f" for the offset
    /// 65496 after the first 65496-byte chunk.
    #[test]
    fn inquire_ut_payload_matches_s() {
        assert_eq!(hex::encode(inquire_ut_payload(0x12, 0)), "1200");
        assert_eq!(hex::encode(inquire_ut_payload(0x12, 65496)), "1282fd0f");
        assert_eq!(RQ_INQUIRE_UT, 152);
    }

    /// Serves `compressed` in chunks of `half` bytes the way the server does, recording the
    /// request payloads.
    fn serve_chunks(
        mut server: tokio::io::DuplexStream,
        full: usize,
        compressed: Vec<u8>,
        half: usize,
    ) -> tokio::task::JoinHandle<Vec<String>> {
        tokio::spawn(async move {
            let keys = Keys::default_keys();
            let mut requests = Vec::new();
            while let Some(f) = try_read_client_frame(&keys, &mut server).await {
                requests.push(hex::encode(&f.payload));
                let mut r = Reader::new(&f.payload);
                r.byte().unwrap();
                let off = r.int32().unwrap() as usize;
                let end = (off + half).min(compressed.len());
                let mut w = Writer::new();
                w.byte(0x0f);
                w.int32(full as i32);
                w.int32(compressed.len() as i32);
                w.int32((end - off) as i32);
                w.raw(&compressed[off..end]);
                write_server_frame(&keys, &mut server, KIND_REPLY, f.typ, &w.into_bytes()).await;
            }
            requests
        })
    }

    /// The chunk assembly of `TestInquireUTAssemblesChunks` without the inflate step: the client
    /// requests the document by offset until the compressed size is reached.
    #[tokio::test]
    async fn inquire_ut_assembles_chunks() {
        let compressed: Vec<u8> = (0..1000u32).map(|i| (i * 7 % 251) as u8).collect();
        let (client, server) = duplex(1 << 16);
        let mut c = Conn::for_test(client, Duration::from_secs(5));
        let srv = serve_chunks(server, 140_000, compressed.clone(), compressed.len() / 2);
        let doc = c.inquire_ut_compressed(0x12).await.unwrap();
        assert_eq!(doc.compressed, compressed);
        assert_eq!(doc.inflated_size, 140_000);
        c.close().await.unwrap();
        let requests = srv.await.unwrap();
        assert_eq!(
            requests,
            [
                "1200".to_owned(),
                hex::encode(inquire_ut_payload(0x12, 500))
            ]
        );
    }

    /// Corrupt documents give the Go errors of `InquireUT`: zlib failures under
    /// `RQ_INQUIRE_UT inflate`, a size mismatch under `RQ_INQUIRE_UT`.
    #[tokio::test]
    async fn inquire_ut_inflate_errors_match_go() {
        use std::io::Write;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(b"<template id=\"1\"/>").unwrap();
        let good = z.finish().unwrap();
        let mut bad_sum = good.clone();
        *bad_sum.last_mut().unwrap() ^= 1;
        let cases: [(Vec<u8>, usize, &str); 5] = [
            (
                vec![1, 2, 3, 4],
                10,
                "RQ_INQUIRE_UT inflate: zlib: invalid header",
            ),
            (
                good[..good.len() - 6].to_vec(),
                18,
                "RQ_INQUIRE_UT inflate: unexpected EOF",
            ),
            (bad_sum, 18, "RQ_INQUIRE_UT inflate: zlib: invalid checksum"),
            (
                // The inflate stops one byte past the announced size (final review M2).
                good.clone(),
                7,
                "RQ_INQUIRE_UT: inflated 8 bytes, header says 7",
            ),
            (
                vec![0x78, 0x9c, 0x07, 0, 0, 0, 0, 0],
                10,
                "RQ_INQUIRE_UT inflate: flate: corrupt input before offset ",
            ),
        ];
        for (compressed, full, want) in cases {
            let (client, server) = duplex(1 << 16);
            let mut c = Conn::for_test(client, Duration::from_secs(5));
            let n = compressed.len();
            let _srv = serve_chunks(server, full, compressed, n);
            let err = c.inquire_ut(0x12).await.unwrap_err();
            assert!(err.to_string().starts_with(want), "{err}, want {want}");
        }
    }

    /// Malformed chunk headers are protocol errors with the Go texts.
    #[tokio::test]
    async fn inquire_ut_rejects_bad_chunks() {
        let cases: [(Vec<u8>, &str); 3] = [
            (vec![], "RQ_INQUIRE_UT header: wire: short buffer"),
            (
                {
                    let mut w = Writer::new();
                    w.byte(0x0f);
                    w.int32(10);
                    w.int32(10);
                    w.int32(0);
                    w.into_bytes()
                },
                "RQ_INQUIRE_UT: empty chunk (total 10)",
            ),
            (
                {
                    let mut w = Writer::new();
                    w.byte(0x0f);
                    w.int32(10);
                    w.int32(10);
                    w.int32(5);
                    w.raw(&[1, 2]);
                    w.into_bytes()
                },
                "RQ_INQUIRE_UT chunk: wire: short buffer",
            ),
        ];
        for (reply, want) in cases {
            let (client, mut server) = duplex(1 << 16);
            let mut c = Conn::for_test(client, Duration::from_secs(5));
            tokio::spawn(async move {
                let keys = Keys::default_keys();
                let f = read_client_frame(&keys, &mut server).await;
                write_server_frame(&keys, &mut server, KIND_REPLY, f.typ, &reply).await;
                server
            });
            let err = c.inquire_ut_compressed(0x12).await.unwrap_err();
            assert_eq!(err.to_string(), want);
        }
    }

    /// Full `TestInquireUTAssemblesChunks`: the assembled document is inflated and compared with
    /// the original.
    #[tokio::test]
    async fn inquire_ut_assembles_chunks_inflated() {
        use std::io::Write;
        let doc = br#"<instr seccode="SBER" long="15.00"/>"#.repeat(4000);
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&doc).unwrap();
        let compressed = z.finish().unwrap();
        let half = compressed.len() / 2;
        let (client, server) = duplex(1 << 16);
        let mut c = Conn::for_test(client, Duration::from_secs(5));
        let srv = serve_chunks(server, doc.len(), compressed, half);
        let got = c.inquire_ut(0x12).await.unwrap();
        assert_eq!(got, doc);
        c.close().await.unwrap();
        let requests = srv.await.unwrap();
        assert!(requests.len() >= 2 && requests[0] == "1200", "{requests:?}");
    }

    /// Final review M2: the announced sizes are bounded (64 MiB) and the inflate stops one byte
    /// past the announced size, so a small zlib bomb cannot allocate more than that.
    #[tokio::test]
    async fn inquire_ut_bounds_the_document() {
        use std::io::Write;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(&vec![0u8; 8 << 20]).unwrap();
        let bomb = z.finish().unwrap();
        let (client, server) = duplex(1 << 16);
        let mut c = Conn::for_test(client, Duration::from_secs(5));
        let n = bomb.len();
        let _srv = serve_chunks(server, 10, bomb, n);
        let err = c.inquire_ut(0x12).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "RQ_INQUIRE_UT: inflated 11 bytes, header says 10"
        );

        let header = |full: i32, total: i32| {
            let mut w = Writer::new();
            w.byte(0x0f);
            w.int32(full);
            w.int32(total);
            w.int32(1);
            w.raw(&[0]);
            w.into_bytes()
        };
        let cases = [
            (
                header(-1, 10),
                "RQ_INQUIRE_UT: inflated size -1 is out of range",
            ),
            (
                header(MAX_DOCUMENT + 1, 10),
                "RQ_INQUIRE_UT: inflated size 67108865 is out of range",
            ),
            (
                header(10, MAX_DOCUMENT + 1),
                "RQ_INQUIRE_UT: compressed size 67108865 is out of range",
            ),
        ];
        for (reply, want) in cases {
            let (client, mut server) = duplex(1 << 16);
            let mut c = Conn::for_test(client, Duration::from_secs(5));
            tokio::spawn(async move {
                let keys = Keys::default_keys();
                let f = read_client_frame(&keys, &mut server).await;
                write_server_frame(&keys, &mut server, KIND_REPLY, f.typ, &reply).await;
                server
            });
            let err = c.inquire_ut_compressed(0x12).await.unwrap_err();
            assert_eq!(err.to_string(), want);
        }
    }
}
