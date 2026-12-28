//! The GTAHub API does not currently supply attachment digests. Bind both
//! checksums to the *release*, separate from its attachment storage host.
//! Paste the two executable lines from SHA256SUMS.txt into the release notes.
use super::*;

// Same format as the release packager. Ignore prose and ZIP checksums.
// Never use an unauthenticated checksum from an arbitrary attachment host.
pub(super) fn hash(asset: &Asset, body: &str) -> Result<String> {
    let mut stated = None;
    for line in body.lines() {
        let mut parts = line.split_ascii_whitespace();
        let (Some(hex), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let name = name.strip_prefix('*').unwrap_or(name);
        if !name.eq_ignore_ascii_case(&asset.name) {
            continue;
        }
        ensure!(
            name == asset.name && stated.is_none(),
            "Ambiguous GTAHub checksum"
        );
        stated = Some(hex);
    }
    if let Some(digest) = asset.digest.as_deref().filter(|x| !x.is_empty()) {
        let hex = digest
            .strip_prefix("sha256:")
            .context("Unexpected GTAHub digest")?;
        ensure!(
            stated.is_none_or(|s| s.eq_ignore_ascii_case(hex)),
            "Conflicting GTAHub hashes"
        );
        stated = Some(hex);
    }
    let hex = stated.context("Missing SHA-256 in the official GTAHub release")?;
    ensure!(
        hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid release hash"
    );
    Ok(hex.to_ascii_lowercase())
}

fn redirect(file: &Download, location: &str) -> Result<()> {
    ensure!(
        !file.cdn.is_empty() && location == file.cdn,
        "Unexpected GTAHub attachment redirect"
    );
    Ok(())
}

// The shared client is configured to reject redirects. Use a separate,
// never-follow client so we can validate the *exact* returned URL first.
pub(super) fn get(file: &Download) -> Result<Vec<u8>> {
    let client = Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(180))
        .user_agent(concat!(
            "Prosecco-Launcher/",
            env!("PROSECCO_LAUNCHER_VERSION")
        ))
        .redirect(Policy::none())
        .build()?;
    let mut response = client.get(&file.url).send()?;
    if response.status().is_redirection() {
        let loc = response
            .headers()
            .get(reqwest::header::LOCATION)
            .context("Missing attachment location")?
            .to_str()?;
        redirect(file, loc)?;
        response = client
            .get(&file.cdn)
            .send()
            .context("GTAHub file server unavailable. Try again later or use From a folder.")?;
    }
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "GTAHub download unavailable"
    );
    verified(file, response)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gtahub_release_notes_pin_both_assets_and_exact_redirects() {
        let mut r = super::super::tests::fixture("6.5.1", b"launcher", b"core");
        for a in &mut r.assets {
            a.digest = None;
        }
        let lines = format!(
            "{:x}  prosecco.exe\r\n{:x}  Prosecco-Launcher.exe",
            Sha256::digest(b"core"),
            Sha256::digest(b"launcher")
        );
        r.body = Some(format!("Notes\n{lines}\n"));
        let pair = offer(&r, "6.5.0").unwrap();
        assert_eq!(pair.info.source, "GTAHub");
        assert_eq!(pair.core.hash, format!("{:x}", Sha256::digest(b"core")));
        let expected = "https://lucia.st/git/prosseco/Prosecco/v6.5.1/2/prosecco.exe";
        assert!(redirect(&pair.core, expected).is_ok());
        for wrong in [
            expected.replace("lucia.st", "lucia.st.invalid"),
            expected.replace("/2/", "/3/"),
            expected.replace("https:", "http:"),
            format!("{expected}?url=other"),
            pair.launcher.cdn,
        ] {
            assert!(redirect(&pair.core, &wrong).is_err());
        }
        for bad in [
            lines.replace("prosecco.exe", "missing"),
            format!("{lines}\n{lines}"),
            lines.replace("prosecco.exe", "Prosecco.exe"),
        ] {
            r.body = Some(bad);
            assert!(offer(&r, "6.5.0").is_err());
        }
        r.body = Some(lines);
        r.assets[0].digest = Some(format!("sha256:{:x}", Sha256::digest(b"other")));
        assert!(offer(&r, "6.5.0").is_err());
    }
}
