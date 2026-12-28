//! Where the hub is.

use std::path::Path;

use gage_connector::client::current;

/// The hub of this computer: where it last listened, or else at the address
/// that a hub has unless it is given another. A computer with no hub there
/// is told how to have one.
fn local(root: &Path) -> String {
    let address = gage_hub::listen(root).unwrap_or_else(gage_hub::default_address);
    format!("http://{address}")
}

/// The hub's base URL, without a trailing slash: the one `named` on the
/// command line or in the environment, otherwise the one on this computer,
/// whose files are under `root`.
pub fn url(named: Option<&str>, root: &Path) -> String {
    named
        .map(current)
        .filter(|url| !url.is_empty())
        .map_or_else(|| local(root), str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hub_is_the_one_named_then_the_one_here() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(url(Some(""), root), "http://127.0.0.1:7433");
        assert_eq!(url(None, root), "http://127.0.0.1:7433");
        assert_eq!(url(Some(" http://a/ "), root), "http://a");

        gage_hub::keep_listen(root, "127.0.0.1:8000".parse().unwrap()).unwrap();
        assert_eq!(url(None, root), "http://127.0.0.1:8000");
        assert_eq!(url(Some("http://a"), root), "http://a");
    }
}
