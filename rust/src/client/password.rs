//! Port of `native/client_password.go`: change_pass.

use super::Client;
use super::orders::invalid;
use crate::{Error, Result};

impl Client {
    /// Sends change_pass (RQ_CHANGE_PWD 3). On success the session keys are NOT changed (D:
    /// the DLL keeps the old keys until the next login), but the saved password is updated for
    /// the next reconnect. The server security policy is I and is not implemented.
    ///
    /// The DLL local checks run first and send nothing: both passwords given, at most 20
    /// bytes, no `;` in the new one, and the two differ. The reply statuses 1 and 2 are
    /// [`Error::ServerText`]. An empty or malformed reply is fatal: the connection is closed,
    /// [`Error::ChangePasswordFatal`] is returned and [`Client::run`] ends with it instead of
    /// recovering, until [`Client::reconnect`].
    pub async fn change_password(&self, old_password: &str, new_password: &str) -> Result<()> {
        if old_password.is_empty() {
            return Err(invalid("You have to specify old password"));
        }
        if new_password.is_empty() {
            return Err(invalid("You have to specify new password"));
        }
        if old_password.len() > 20 || new_password.len() > 20 {
            return Err(invalid("Password cannot be longer than 20 characters."));
        }
        if new_password.contains(';') {
            return Err(invalid("Forbiden character: ';'"));
        }
        if old_password == new_password {
            return Err(invalid("The same passwords specified"));
        }
        let reply = match self
            .inner
            .conn
            .change_password(old_password.to_owned(), new_password.to_owned())
            .await
        {
            Ok(r) => r,
            Err(e) => {
                if matches!(e.root(), Error::ChangePasswordFatal) {
                    // Order matters: publish the terminal failure first, then close the
                    // socket; a concurrent `run` poll that sees the closed link also sees the
                    // failure and must not start recovery.
                    self.mark_fatal();
                    self.inner.conn.close().await;
                }
                return Err(e);
            }
        };
        match reply.status {
            0 => {
                self.lock().password = new_password.to_owned();
                Ok(())
            }
            1 => Err(Error::ServerText("Wrong oldpass specified.".into())),
            2 => Err(Error::ServerText(reply.message)),
            n => Err(Error::Protocol(format!(
                "RQ_CHANGE_PWD: unknown status {n} (I)"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::testserver::{LOGIN, PASSWORD, REPLY_FLAGS, Server};
    use crate::testutil::fixture;
    use crate::{Client, ClientConfig};

    async fn client(reply: Vec<u8>) -> Client {
        let mut srv = Server::new();
        srv.startup = fixture("records/testdata/startup-demo.hex");
        srv.handle(3, move |_| (REPLY_FLAGS, reply.clone()));
        let srv = Arc::new(srv);
        let cfg = ClientConfig {
            login: LOGIN.into(),
            password: PASSWORD.into(),
            dial: Some(srv.dialer()),
            ..Default::default()
        };
        Client::dial(cfg).await.unwrap()
    }

    /// A successful change replaces the saved password (the next reconnect uses it); a refused
    /// one keeps it.
    #[tokio::test]
    async fn success_updates_the_saved_password() {
        let c = client(fixture("session/testdata/changepwd-reply-ok.hex")).await;
        assert_eq!(c.lock().password, PASSWORD);
        c.change_password("OldPass2!", "TestPass1!").await.unwrap();
        assert_eq!(c.lock().password, "TestPass1!");

        let c = client(fixture("session/testdata/changepwd-reply-wrong-old.hex")).await;
        c.change_password("OldPass2!", "TestPass1!")
            .await
            .unwrap_err();
        assert_eq!(c.lock().password, PASSWORD);
    }
}
