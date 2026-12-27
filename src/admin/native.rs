// Legacy MySQL 8.4 interoperability, disabled by default. New accounts
// continue to use caching_sha2_password unless the plugin is named explicitly.
use super::*;

impl User {
    pub(super) fn plugin(&self) -> &'static str {
        if self.native {
            "mysql_native_password"
        } else {
            "caching_sha2_password"
        }
    }

    pub(super) fn set_native_hash(&mut self, value: &str) -> Result<()> {
        const BAD: &str = "1827 HY000 The password hash doesn't have the expected format";
        let hex = value.strip_prefix('*').ok_or(BAD)?;
        require(
            hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
            BAD,
        )?;
        // Keep the existing fixed-width snapshot and password history slots.
        // Only the first 20 bytes are meaningful for the native plugin.
        let mut hash = [0; 32];
        for (i, byte) in hash[..20].iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| BAD)?;
        }
        self.password_changed = expiration::now();
        self.password_expired = false;
        self.native = true;
        self.verifier = Some(hash);
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn verify_native(&self, salt: Option<&[u8]>, response: &[u8]) -> bool {
        use ring::digest::{digest, Context, SHA1_FOR_LEGACY_USE_ONLY as SHA1};
        use subtle::ConstantTimeEq;
        let Some(hash) = self.verifier.as_ref().map(|v| &v[..20]) else {
            return false;
        };
        let candidate = if let Some(salt) = salt {
            if salt.len() != 20 || response.len() != 20 {
                return false;
            }
            let mut mask = Context::new(&SHA1);
            mask.update(salt);
            mask.update(hash);
            let mut stage = [0u8; 20];
            for ((out, a), b) in stage.iter_mut().zip(response).zip(mask.finish().as_ref()) {
                *out = a ^ b;
            }
            digest(&SHA1, &stage)
        } else {
            digest(&SHA1, digest(&SHA1, response).as_ref())
        };
        bool::from(candidate.as_ref().ct_eq(hash))
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    pub fn enable_native_password(&self) -> Result<()> {
        require(
            matches!(self.version, Version::V84),
            "mysqlNativePassword requires MySQL 8.4",
        )?;
        self.server.state.borrow_mut().native_password = true;
        Ok(())
    }

    pub fn uses_native_password(&self, name: &str) -> bool {
        let state = self.server.state.borrow();
        state.native_password && state.login_user(name).is_some_and(|(_, u)| u.native)
    }
}
