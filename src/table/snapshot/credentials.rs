// The MySQL fast-auth protocol needs a recoverable verifier. Keep it and
// password history out of plaintext table images. The key belongs to the
// private data directory, so a copy of the entire directory remains sensitive.
use super::*;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};

const KEY: &str = ".mylitedb-accounts-v1.key";
const BAD: &str = "Account snapshot protection failed";

pub(super) type Identity = std::cell::OnceCell<ring::digest::Digest>;

fn key(store: &Store, identity: &Identity, create: bool) -> Result<LessSafeKey> {
    let bytes = match store.read(KEY, 32).map_err(|_| BAD)? {
        Some(bytes) => bytes,
        None if create && identity.get().is_none() => {
            let mut bytes = vec![0; 32];
            getrandom::fill(&mut bytes).map_err(|_| BAD)?;
            store.replace(KEY, &bytes).map_err(|_| BAD)?;
            bytes
        }
        None => return Err(BAD.into()),
    };
    // Do not silently rotate a missing or replaced key during a commit.
    let fingerprint = ring::digest::digest(&ring::digest::SHA256, &bytes);
    require(
        identity.get_or_init(|| fingerprint).as_ref() == fingerprint.as_ref(),
        BAD,
    )?;
    Ok(LessSafeKey::new(
        UnboundKey::new(&AES_256_GCM, &bytes).map_err(|_| BAD)?,
    ))
}

pub(super) fn seal(store: &TableStore, image: &mut Value) -> Result<()> {
    if image["accounts"]["users"]
        .as_array()
        .is_some_and(Vec::is_empty)
    {
        return Ok(());
    }
    let mut body = serde_json::to_vec(&image["accounts"]).map_err(|_| BAD)?;
    let mut nonce = [0; 12];
    getrandom::fill(&mut nonce).map_err(|_| BAD)?;
    let aad = Aad::from(image["uuid"].as_str().ok_or(BAD)?.as_bytes());
    key(&store.file, &store.account_key, true)?
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), aad, &mut body)
        .map_err(|_| BAD)?;
    image["accounts"] =
        json!({"sealed_v1":crate::binary::hex(&body),"nonce":crate::binary::hex(&nonce)});
    Ok(())
}

pub(super) fn open(store: &Store, identity: &Identity, image: &mut Value) -> Result<()> {
    let Some(sealed) = image["accounts"].get("sealed_v1") else {
        // Legacy snapshots are upgraded on the next successful save.
        return Ok(());
    };
    let mut body = crate::binary::unhex(sealed.as_str().ok_or(BAD)?).ok_or(BAD)?;
    let nonce = crate::binary::unhex(image["accounts"]["nonce"].as_str().ok_or(BAD)?).ok_or(BAD)?;
    let aad = Aad::from(image["uuid"].as_str().ok_or(BAD)?.as_bytes());
    let plain = key(store, identity, false)?
        .open_in_place(
            Nonce::try_assume_unique_for_key(&nonce).map_err(|_| BAD)?,
            aad,
            &mut body,
        )
        .map_err(|_| BAD)?;
    image["accounts"] = serde_json::from_slice(plain).map_err(|_| BAD)?;
    Ok(())
}
