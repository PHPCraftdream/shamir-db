/**
 * Plain-data result of opening/resuming a session.
 *
 * PLATFORM-AGNOSTIC.
 */

import type { WsFramer } from '../framing.js';
import type { ChannelBinding } from './binding.js';
import type { DictionaryCache } from '../../support/dictionary/dictionary-cache.js';

/** Plain data produced by a successful session open/resume; the ShamirClient constructor consumes it. */
export interface SessionOpened {
  framer: WsFramer;
  sessionId: Uint8Array;
  serverPubKey: Uint8Array;
  expiresAtNs: bigint;
  resumptionTicket: Uint8Array | undefined;
  resumptionExpiresAtNs: bigint | undefined;
  serverQueryVersion: number;
  /** NFC-normalised username; undefined on resumed sessions. */
  normalizedUser: string | undefined;
  binding: ChannelBinding;
  /**
   * Pin of this session's server identity: SHA256(serverPubKey). Persist it
   * and pass it back as `trustedPin` on later connections.
   */
  trustedPin: Uint8Array;
  /**
   * FK1-D §4: the dictionary cache filled from the `auth_ok.dictionaries`
   * tail at THIS authorization (wholesale replace on a fresh auth). A
   * resumed session carries an EMPTY cache — resume never redelivers
   * dictionaries; the §B.7 fenced-refresh path is a later lane.
   */
  dictionaries: DictionaryCache;
}
