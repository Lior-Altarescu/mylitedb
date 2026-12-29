// Use the legacy client's own protocol primitives for disposable plugin fixtures.
import auth from "mysql/lib/protocol/Auth.js";

export function nativeVerifier(password) {
  const stage = auth.sha1(Buffer.from(password, "utf8"));
  return "*" + Buffer.from(auth.sha1(stage), "latin1").toString("hex").toUpperCase();
}
