import { base64urlDecode, base64urlEncode, bytesToUuid, utf8 } from "./encoding";

const MAC_PREFIX = "botseat-relay-instance:";
const ID_LEN = 16;
const TV_LEN = 2;
const MAC_LEN = 32;

export interface InstanceIdentity {
  instanceId: string;
  termsVersion: number;
}

async function hmacKey(secret: string, usage: "sign" | "verify"): Promise<CryptoKey> {
  return crypto.subtle.importKey("raw", utf8(secret), { name: "HMAC", hash: "SHA-256" }, false, [usage]);
}

function macInput(idBytes: Uint8Array, tvBytes: Uint8Array): Uint8Array<ArrayBuffer> {
  const prefix = utf8(MAC_PREFIX);
  const out = new Uint8Array(prefix.length + ID_LEN + TV_LEN);
  out.set(prefix, 0);
  out.set(idBytes, prefix.length);
  out.set(tvBytes, prefix.length + ID_LEN);
  return out;
}

/** Issues `base64url(instanceId[16] || termsVersion[2, BE] || HMAC-SHA256(secret, prefix || id || tv))`. */
export async function issueInstanceToken(
  secret: string,
  termsVersion: number,
): Promise<InstanceIdentity & { instanceToken: string }> {
  const idBytes = new Uint8Array(ID_LEN);
  crypto.getRandomValues(idBytes);
  idBytes[6] = (idBytes[6]! & 0x0f) | 0x40; // UUID v4
  idBytes[8] = (idBytes[8]! & 0x3f) | 0x80;
  const tvBytes = new Uint8Array([(termsVersion >> 8) & 0xff, termsVersion & 0xff]);
  const mac = new Uint8Array(await crypto.subtle.sign("HMAC", await hmacKey(secret, "sign"), macInput(idBytes, tvBytes)));
  const raw = new Uint8Array(ID_LEN + TV_LEN + MAC_LEN);
  raw.set(idBytes, 0);
  raw.set(tvBytes, ID_LEN);
  raw.set(mac, ID_LEN + TV_LEN);
  return { instanceId: bytesToUuid(idBytes), termsVersion, instanceToken: base64urlEncode(raw) };
}

/** Stateless verification; `crypto.subtle.verify` compares the MAC in constant time. */
export async function verifyInstanceToken(secret: string, token: string): Promise<InstanceIdentity | null> {
  const raw = base64urlDecode(token);
  if (!raw || raw.length !== ID_LEN + TV_LEN + MAC_LEN) return null;
  const idBytes = raw.slice(0, ID_LEN);
  const tvBytes = raw.slice(ID_LEN, ID_LEN + TV_LEN);
  const mac = raw.slice(ID_LEN + TV_LEN);
  const ok = await crypto.subtle.verify("HMAC", await hmacKey(secret, "verify"), mac, macInput(idBytes, tvBytes));
  if (!ok) return null;
  return { instanceId: bytesToUuid(idBytes), termsVersion: (tvBytes[0]! << 8) | tvBytes[1]! };
}
