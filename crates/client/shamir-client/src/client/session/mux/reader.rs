//! Frame decoding and the background reader task for the rid-demux mux.

use std::io::Cursor;
use std::sync::Arc;

use rmpv::Value;
use serde::Deserialize;
use tokio::sync::oneshot;

use shamir_connect::common::envelope::{ROLE_ERROR, ROLE_PUSH, ROLE_RESPONSE};
use shamir_connect::common::push_envelope::{PushEnvelope, PushKind};

use shamir_query_types::subscription_wire::{decode_push, PushKind as WirePushKind};
use shamir_transport_tcp::framing::{read_frame_into, FrameError, MAX_FRAME_SIZE_DEFAULT};

use crate::client::transport::WsPeerClose;
use crate::error::{ClientError, CloseCause};

use super::lifecycle::{Lifecycle, LifecycleHooks, ShutdownGuard};

#[cfg(test)]
mod hostile_tests;
#[cfg(test)]
mod push_tests;
#[cfg(test)]
mod stream_tests;

/// Result of a demux decode: either a response payload or a transport-level
/// error string, both tagged with the correlation id.
enum DemuxResult {
    /// Success envelope: `(rid, payload_bytes)`.
    Response {
        rid: Option<u32>,
        payload: Vec<u8>,
    },
    /// Error envelope: `(rid, error_string)`.
    Error {
        rid: Option<u32>,
        error: String,
    },
    Push(PushEnvelope),
}

/// Container nesting a post-auth frame may carry: `[role, rid, bin]` is 1 deep and a
/// push `[3, {..}]` 2 deep; anything deeper is hostile.
const MAX_FRAME_DEPTH: usize = 8;

fn decode_frame(buf: &[u8]) -> Option<DemuxResult> {
    // Bound the nesting BEFORE the recursive value decode below, so a peer
    // cannot drive the reader into unbounded recursion.
    if shamir_connect::common::msgpack_extent::depth_exceeds(buf, buf.len(), MAX_FRAME_DEPTH) {
        return None;
    }
    let mut decoder = rmp_serde::Deserializer::new(Cursor::new(buf));
    let value = Value::deserialize(&mut decoder).ok()?;
    if decoder.get_ref().position() != buf.len() as u64 {
        return None;
    }
    let fields = value.as_array()?;
    let role = fields.first()?.as_u64()?;
    match role {
        role if role == u64::from(ROLE_RESPONSE) && fields.len() == 3 => {
            let rid = decode_optional_rid(&fields[1])?;
            let Value::Binary(payload) = &fields[2] else {
                return None;
            };
            Some(DemuxResult::Response {
                rid,
                payload: payload.clone(),
            })
        }
        role if role == u64::from(ROLE_ERROR) && fields.len() == 3 => {
            let rid = decode_optional_rid(&fields[1])?;
            let error = fields[2].as_str()?.to_owned();
            Some(DemuxResult::Error { rid, error })
        }
        role if role == u64::from(ROLE_PUSH) && fields.len() == 2 => {
            // Decode the push root from the ORIGINAL bytes: re-encoding the
            // parsed value would launder non-canonical identifier encodings.
            let payload = buf.strip_prefix(&[0x92, ROLE_PUSH][..])?;
            let push = decode_push(payload).ok()?;
            Some(DemuxResult::Push(push_root_to_envelope(push)))
        }
        _ => None,
    }
}

fn push_root_to_envelope(
    push: shamir_query_types::subscription_wire::SubscriptionPush,
) -> PushEnvelope {
    let kind = match push.kind {
        WirePushKind::Event => PushKind::Event,
        WirePushKind::Gap => PushKind::Gap,
        WirePushKind::SlowConsumer => PushKind::SlowConsumer,
        WirePushKind::Ready => PushKind::Ready,
        WirePushKind::Closed => PushKind::Closed,
    };
    PushEnvelope {
        push: kind,
        sub: push.sub,
        seq: push.seq,
        data: push.data,
        gap_at: push.gap_at,
    }
}

fn decode_optional_rid(value: &rmpv::Value) -> Option<Option<u32>> {
    match value {
        rmpv::Value::Nil => Some(None),
        rmpv::Value::Integer(number) => number
            .as_u64()
            .and_then(|rid| u32::try_from(rid).ok())
            .map(Some),
        _ => None,
    }
}

/// Await the reader task's response for `rid`, optionally bounded by a
/// per-request deadline.
///
/// - `timeout == None` → unbounded await (the original behaviour): resolve
///   only when the reader task delivers the payload, a transport error, or
///   drops the sender (connection closed).
/// - `timeout == Some(d)` → bound the await via [`tokio::time::timeout`]. On
///   elapse, the now-orphaned pending entry for `rid` is removed (so a late
///   response is cleanly dropped instead of leaking a dead sender) and
///   [`ClientError::RequestTimeout`] is returned.
///
/// Collapses the three success/error outcomes into a single
/// `Result<Vec<u8>, ClientError>`: `Ok(payload)` on success, the reader
/// task's `ClientError` on a delivered error, `ConnectionClosed` if the
/// sender was dropped, or `RequestTimeout` on deadline elapse.
///
/// The receive is raced against [`Lifecycle::closed_wait`]
/// (RV-CLIENT-B80C0D09, belt-and-suspenders): even a hypothetically
/// stranded pending entry can never hang the caller — closure unblocks it
/// and the orphaned entry is removed.
pub(crate) async fn await_pending_response(
    rx: oneshot::Receiver<Result<Vec<u8>, ClientError>>,
    timeout: Option<std::time::Duration>,
    state: &Lifecycle,
    rid: u32,
) -> Result<Vec<u8>, ClientError> {
    let recv = match timeout {
        None => tokio::select! {
            biased;
            r = rx => r,
            cause = state.closed_wait() => {
                state.pending.map.remove_sync(&rid);
                return Err(ClientError::ConnectionClosed(cause));
            }
        },
        Some(d) => tokio::select! {
            biased;
            r = tokio::time::timeout(d, rx) => match r {
                Ok(res) => res,
                Err(_elapsed) => {
                    state.pending.map.remove_sync(&rid);
                    return Err(ClientError::RequestTimeout(d));
                }
            },
            cause = state.closed_wait() => {
                state.pending.map.remove_sync(&rid);
                return Err(ClientError::ConnectionClosed(cause));
            }
        },
    };
    match recv {
        Ok(inner) => inner,
        // oneshot sender was dropped — reader task died.
        Err(_) => Err(ClientError::ConnectionClosed(
            state.cause().unwrap_or(CloseCause::ReaderCancelled),
        )),
    }
}

/// Background reader loop.  Owns the read half; demuxes frames to pending
/// waiters and live/early subscription channels via the coherent subscription mutex.
///
/// A [`ShutdownGuard`] is installed BEFORE the loop: EOF and I/O errors set
/// their cause explicitly; abort/cancel/panic fall back to
/// [`CloseCause::ReaderCancelled`]. The guard's `Drop` runs the idempotent
/// [`Lifecycle::shutdown`], so EVERY exit path closes subscriptions and
/// drains pending requests.
pub(crate) async fn reader_task<R>(
    mut reader: R,
    state: Lifecycle,
    guard: ShutdownGuard,
    hooks: LifecycleHooks,
) where
    R: tokio::io::AsyncRead + Unpin,
{
    // T-tcp-1: reuse a single buffer across frames — avoids per-frame heap
    // allocation. Capacity grows to the high-water mark and is never freed
    // until the task exits. Borrow is fully released before every `.await`
    // below that is not `read_frame_into` itself, so no lifetime crosses an
    // unrelated await point.
    let mut frame_buf: Vec<u8> = Vec::with_capacity(4096);
    let cause: CloseCause = loop {
        match read_frame_into(&mut reader, MAX_FRAME_SIZE_DEFAULT, &mut frame_buf).await {
            Ok(()) => {}
            Err(FrameError::PeerEof) => {
                // Peer dropped the stream mid-header — same cause as a
                // graceful close from the reader's point of view.
                break CloseCause::PeerEof;
            }
            Err(FrameError::PeerClose) => {
                // Graceful close from server.
                break CloseCause::PeerEof;
            }
            Err(e) => {
                if let Some(cause) = WsPeerClose::cause_of(&e) {
                    break cause;
                }
                tracing::debug!("reader_task: read_frame error: {e}");
                let s: Arc<str> = Arc::from(e.to_string());
                break CloseCause::Io(s);
            }
        }
        let result = match decode_frame(&frame_buf) {
            Some(r @ (DemuxResult::Response { .. } | DemuxResult::Error { .. })) => r,
            Some(DemuxResult::Push(envelope)) => {
                // Per-key registry transition owns the routing decision and
                // keeps the sender operation ordered against early flush.
                state.subs.route(envelope);
                continue;
            }
            None => {
                tracing::warn!("reader_task: invalid envelope ({} bytes)", frame_buf.len());
                break CloseCause::Protocol(Arc::from("invalid response envelope"));
            }
        };

        let (rid, outcome) = match result {
            DemuxResult::Response { rid, payload } => (rid, Ok(payload)),
            DemuxResult::Error { rid, error } => (rid, Err(ClientError::Server { code: error })),
            DemuxResult::Push(_) => unreachable!(),
        };

        let rid = match rid {
            Some(r) => r,
            None => {
                // Response/error envelope without rid — unusual but harmless.
                tracing::debug!("reader_task: frame without rid, dropping");
                continue;
            }
        };

        let sender = state.pending.map.remove_sync(&rid).map(|(_, tx)| tx);

        match sender {
            Some(tx) => {
                // Ignore the error: the waiter may have been cancelled.
                let _ = tx.send(outcome);
            }
            None => {
                // Late response for a cancelled/timed-out request.
                tracing::debug!("reader_task: no waiter for rid={rid}, dropping");
            }
        }
    };

    guard.set(cause.clone());
    #[cfg(test)]
    if let Some(hook) = &hooks.reader_before_shutdown {
        hook.fire().await;
    }
    #[cfg(not(test))]
    let _ = &hooks; // zero-sized in production builds
                    // Dropping the guard runs the idempotent shutdown with `cause`.
    drop(guard);
}
