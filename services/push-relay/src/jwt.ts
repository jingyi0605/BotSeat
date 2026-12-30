import { base64urlEncode, pemToDer, utf8 } from "./encoding";

/** Counters used by tests to prove tokens are cached instead of re-signed per request. */
export const signStats = { es256: 0, rs256: 0 };

export async function importEs256Key(p8Pem: string): Promise<CryptoKey> {
  const der = pemToDer(p8Pem);
  if (!der) throw new Error("invalid_pem");
  return crypto.subtle.importKey("pkcs8", der, { name: "ECDSA", namedCurve: "P-256" }, false, ["sign"]);
}

export async function importRs256Key(pkcs8Pem: string): Promise<CryptoKey> {
  const der = pemToDer(pkcs8Pem);
  if (!der) throw new Error("invalid_pem");
  return crypto.subtle.importKey("pkcs8", der, { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" }, false, ["sign"]);
}

function signingInput(header: object, claims: object): string {
  return `${base64urlEncode(utf8(JSON.stringify(header)))}.${base64urlEncode(utf8(JSON.stringify(claims)))}`;
}

/** ES256 JWT. WebCrypto ECDSA already yields IEEE P1363 `r || s`, which is the JOSE format. */
export async function signEs256(key: CryptoKey, header: object, claims: object): Promise<string> {
  const input = signingInput({ alg: "ES256", ...header }, claims);
  const sig = new Uint8Array(await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, key, utf8(input)));
  signStats.es256++;
  return `${input}.${base64urlEncode(sig)}`;
}

export async function signRs256(key: CryptoKey, header: object, claims: object): Promise<string> {
  const input = signingInput({ alg: "RS256", typ: "JWT", ...header }, claims);
  const sig = new Uint8Array(await crypto.subtle.sign("RSASSA-PKCS1-v1_5", key, utf8(input)));
  signStats.rs256++;
  return `${input}.${base64urlEncode(sig)}`;
}
