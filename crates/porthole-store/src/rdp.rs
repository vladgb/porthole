//! Reads `.rdp` files and `rdp://` links.
//!
//! Both come from other people: hostile ones are a known way to get someone to sign in to an
//! attacker's PC and share folders with it. So this only reads what Porthole can offer, reports the
//! rest in [`RdpFile::ignored`], and leaves connecting to the user's decision.

use std::collections::HashMap;

/// Longer files are refused. Real ones are a few kilobytes, signed ones a little more.
pub const MAX_SIZE: usize = 256 * 1024;
const MAX_TEXT: usize = 256;

/// Worded for people.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RdpError {
    #[error("this isn't a Remote Desktop file")]
    NotRdp,
    #[error("the file is too large to be a Remote Desktop file")]
    TooLarge,
    #[error("it doesn't say which PC to connect to")]
    NoAddress,
    #[error("the PC's address isn't valid")]
    InvalidAddress,
    #[error("this PC is only reachable through an RD Gateway ({0}), which Porthole doesn't support yet")]
    Gateway(String),
}

/// Something the file asks for that Porthole doesn't take from a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ignored {
    SharedFolders,
    ProgramArguments,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdpFile {
    /// `host`, `host:port` or `[v6]:port`.
    pub address: String,
    /// `DOMAIN\user`, `user@domain` or `user`.
    pub username: Option<String>,
    /// Show only this program (RemoteApp).
    pub program: Option<String>,
    pub clipboard: bool,
    pub audio: bool,
    /// The file asks for the microphone; the user decides.
    pub microphone: bool,
    /// The file asks for cameras; the user decides.
    pub camera: bool,
    pub all_monitors: bool,
    pub ignored: Vec<Ignored>,
}

/// Reads the contents of an `.rdp` file: `name:type:value` lines, in UTF-8 or (as Windows writes
/// them) UTF-16.
pub fn parse_file(contents: &[u8]) -> Result<RdpFile, RdpError> {
    if contents.len() > MAX_SIZE {
        return Err(RdpError::TooLarge);
    }
    let text = decode(contents);
    let settings: Settings = text.lines().filter_map(setting).collect();
    if settings.is_empty() {
        return Err(RdpError::NotRdp);
    }
    from_settings(&settings)
}

/// Reads an `rdp:` link, in Microsoft's form (`rdp://full%20address=s:pc:3389&audiomode=i:2`) or as
/// `rdp://user@host:port`. A password in the link is dropped.
pub fn parse_link(link: &str) -> Result<RdpFile, RdpError> {
    if link.len() > MAX_SIZE {
        return Err(RdpError::TooLarge);
    }
    let rest = match link.split_at_checked(4) {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("rdp:") => rest,
        _ => return Err(RdpError::NotRdp),
    };
    let rest = rest.strip_prefix("//").unwrap_or(rest);

    let settings: Settings = rest
        .trim_end_matches('/')
        .split('&')
        .filter_map(|part| {
            let (name, value) = part.split_once('=')?;
            setting(&format!("{}:{}", percent_decode(name)?, percent_decode(value)?))
        })
        .collect();
    if !settings.is_empty() {
        return from_settings(&settings);
    }

    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (user, address) = match authority.rsplit_once('@') {
        Some((user, address)) => (user.split(':').next(), address),
        None => (None, authority),
    };
    let mut settings = Settings::new();
    settings.insert(
        "full address".into(),
        percent_decode(address).ok_or(RdpError::InvalidAddress)?,
    );
    if let Some(user) = user.and_then(percent_decode) {
        settings.insert("username".into(), user);
    }
    from_settings(&settings)
}

/// Values by lower-case name.
type Settings = HashMap<String, String>;

/// `name:type:value`, where the type is `s` (text), `i` (number) or `b` (binary).
fn setting(line: &str) -> Option<(String, String)> {
    let mut parts = line.trim().splitn(3, ':');
    let (name, kind, value) = (parts.next()?.trim(), parts.next()?, parts.next()?);
    let named = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ');
    if !named || !matches!(kind.trim(), "s" | "i" | "b" | "S" | "I" | "B") {
        return None;
    }
    Some((name.to_ascii_lowercase(), value.trim().to_owned()))
}

fn from_settings(settings: &Settings) -> Result<RdpFile, RdpError> {
    let text = |name: &str| settings.get(name).map(|v| clean(v)).filter(|v| !v.is_empty());
    let number = |name: &str| settings.get(name).and_then(|v| v.parse::<u32>().ok());

    let address = settings
        .get("full address")
        .or_else(|| settings.get("alternate full address"))
        .filter(|a| !a.is_empty())
        .ok_or(RdpError::NoAddress)?;
    let address = address_with_port(address, number("server port"))?;

    // 1: always through the gateway. 2 tries directly first, so that can work.
    if let Some(gateway) = text("gatewayhostname")
        && number("gatewayusagemethod") == Some(1)
    {
        return Err(RdpError::Gateway(gateway));
    }

    let username = text("username").map(|user| match text("domain") {
        Some(domain) if !user.contains(['\\', '@']) => format!("{domain}\\{user}"),
        _ => user,
    });
    let program = text("remoteapplicationprogram").filter(|_| number("remoteapplicationmode") == Some(1));

    let mut ignored = Vec::new();
    if text("drivestoredirect").is_some() || number("redirectdrives").is_some_and(|n| n != 0) {
        ignored.push(Ignored::SharedFolders);
    }
    if program.is_some() && text("remoteapplicationcmdline").is_some() {
        ignored.push(Ignored::ProgramArguments);
    }
    Ok(RdpFile {
        address,
        username,
        program,
        clipboard: number("redirectclipboard") != Some(0),
        // 0: play here, 1: on the PC, 2: nowhere.
        audio: number("audiomode").unwrap_or(0) == 0,
        microphone: number("audiocapturemode") == Some(1),
        camera: text("camerastoredirect").is_some(),
        all_monitors: number("use multimon") == Some(1),
        ignored,
    })
}

/// Checks the address and adds the port from its own setting, unless the address has one.
///
/// Only letters, digits and address punctuation: anything else (spaces, invisible or
/// direction-changing characters) could make an address look like another one.
fn address_with_port(address: &str, port: Option<u32>) -> Result<String, RdpError> {
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']' | '%');
    if address.len() > MAX_TEXT || !address.chars().all(allowed) || !address.chars().any(char::is_alphanumeric) {
        return Err(RdpError::InvalidAddress);
    }
    let bare_v6 = !address.starts_with('[') && address.matches(':').count() > 1;
    let has_port = !bare_v6 && address.rsplit(']').next().is_some_and(|end| end.contains(':'));
    match port {
        Some(port) if !has_port => match u16::try_from(port) {
            Ok(0) | Err(_) => Err(RdpError::InvalidAddress),
            Ok(port) if bare_v6 => Ok(format!("[{address}]:{port}")),
            Ok(port) => Ok(format!("{address}:{port}")),
        },
        _ => Ok(address.to_owned()),
    }
}

/// Text fit to show: no control, invisible or direction-changing characters, and not endless.
fn clean(text: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let cleaned: String = text.chars().filter(|&c| !hidden(c)).take(MAX_TEXT).collect();
    cleaned.trim().to_owned()
}

fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&b| unit(b)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // UTF-16 without a byte order mark: names are plain ASCII, so every other byte is 0.
        [first, 0, ..] if *first != 0 => utf16(bytes, u16::from_le_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// `None` if the result isn't UTF-8 or an escape is broken.
fn percent_decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digit = |b: Option<u8>| char::from(b?).to_digit(16);
            let value = digit(bytes.next())? * 16 + digit(bytes.next())?;
            out.push(u8::try_from(value).ok()?);
        } else {
            out.push(byte);
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "screen mode id:i:2\r\nuse multimon:i:1\r\nfull address:s:pc.example.com\r\n\
        server port:i:3390\r\nusername:s:alice\r\ndomain:s:CONTOSO\r\naudiomode:i:0\r\nredirectclipboard:i:0\r\n\
        audiocapturemode:i:1\r\ncamerastoredirect:s:*\r\ndrivestoredirect:s:*\r\npassword 51:b:01000000D08C\r\n";

    fn plain(address: &str) -> RdpFile {
        RdpFile {
            address: address.into(),
            username: None,
            program: None,
            clipboard: true,
            audio: true,
            microphone: false,
            camera: false,
            all_monitors: false,
            ignored: Vec::new(),
        }
    }

    #[test]
    fn reads_a_file() {
        let expected = RdpFile {
            username: Some(r"CONTOSO\alice".into()),
            clipboard: false,
            microphone: true,
            camera: true,
            all_monitors: true,
            ignored: vec![Ignored::SharedFolders],
            ..plain("pc.example.com:3390")
        };
        assert_eq!(parse_file(FILE.as_bytes()), Ok(expected));
        assert_eq!(parse_file(b"full address:s:pc"), Ok(plain("pc")));
        assert_eq!(parse_file(b"FULL ADDRESS:S: pc \n\nnonsense"), Ok(plain("pc")));
    }

    #[test]
    fn reads_every_encoding() {
        let expected = parse_file(FILE.as_bytes());
        let le: Vec<u8> = FILE.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = FILE.encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert_eq!(parse_file(&le), expected);
        assert_eq!(parse_file(&[&[0xff, 0xfe], le.as_slice()].concat()), expected);
        assert_eq!(parse_file(&[&[0xfe, 0xff], be.as_slice()].concat()), expected);
        assert_eq!(parse_file(&[&[0xef, 0xbb, 0xbf], FILE.as_bytes()].concat()), expected);
    }

    #[test]
    fn reads_programs() {
        let file = parse_file(
            b"full address:s:pc\nremoteapplicationmode:i:1\nremoteapplicationprogram:s:||Excel\n\
              remoteapplicationcmdline:s:/x",
        )
        .unwrap();
        assert_eq!(file.program.as_deref(), Some("||Excel"));
        assert_eq!(file.ignored, [Ignored::ProgramArguments]);
        let off = parse_file(b"full address:s:pc\nremoteapplicationmode:i:0\nremoteapplicationprogram:s:||Excel");
        assert_eq!(off.unwrap().program, None);
    }

    #[test]
    fn combines_address_and_port() {
        let address = |address: &str, port: &str| {
            parse_file(format!("full address:s:{address}\nserver port:i:{port}").as_bytes()).map(|f| f.address)
        };
        assert_eq!(address("pc", "3390").unwrap(), "pc:3390");
        assert_eq!(address("pc:3391", "3390").unwrap(), "pc:3391");
        assert_eq!(address("fe80::1", "3390").unwrap(), "[fe80::1]:3390");
        assert_eq!(address("[fe80::1]", "3390").unwrap(), "[fe80::1]:3390");
        assert_eq!(address("[fe80::1]:3391", "3390").unwrap(), "[fe80::1]:3391");
        assert_eq!(address("pc", "0"), Err(RdpError::InvalidAddress));
        assert_eq!(address("pc", "70000"), Err(RdpError::InvalidAddress));
    }

    #[test]
    fn refuses_what_it_cannot_open() {
        assert_eq!(parse_file(b""), Err(RdpError::NotRdp));
        assert_eq!(parse_file(b"\x89PNG\r\n\x1a\n\0\0\0"), Err(RdpError::NotRdp));
        assert_eq!(parse_file(b"<html>a:b:c</html>"), Err(RdpError::NotRdp));
        assert_eq!(parse_file(b"audiomode:i:0"), Err(RdpError::NoAddress));
        assert_eq!(parse_file(b"full address:s:"), Err(RdpError::NoAddress));
        assert_eq!(parse_file(&vec![b'a'; MAX_SIZE + 1]), Err(RdpError::TooLarge));
        let gateway = "full address:s:pc\ngatewayhostname:s:gw.example.com\ngatewayusagemethod:i:";
        assert_eq!(
            parse_file(format!("{gateway}1").as_bytes()),
            Err(RdpError::Gateway("gw.example.com".into()))
        );
        assert!(parse_file(format!("{gateway}2").as_bytes()).is_ok());
    }

    #[test]
    fn addresses_cannot_disguise_themselves() {
        for address in [
            "good.com evil.com",
            "good\u{202e}moc.live",
            "pc\u{200b}",
            "a@b",
            "a/b",
            "::",
            "<b>pc</b>",
        ] {
            assert_eq!(
                parse_file(format!("full address:s:{address}").as_bytes()),
                Err(RdpError::InvalidAddress),
                "{address:?}"
            );
        }
        let file = parse_file("full address:s:pc\nusername:s:al\u{202e}ice\u{7}".as_bytes()).unwrap();
        assert_eq!(file.username.as_deref(), Some("alice"));
        let long = format!("full address:s:pc\nusername:s:{}", "x".repeat(5000));
        assert_eq!(parse_file(long.as_bytes()).unwrap().username.unwrap().len(), MAX_TEXT);
    }

    #[test]
    fn reads_links() {
        let file = parse_link("rdp://full%20address=s:pc.example.com:3390&audiomode=i:2&username=s:CONTOSO%5Calice");
        let expected = RdpFile {
            username: Some(r"CONTOSO\alice".into()),
            audio: false,
            ..plain("pc.example.com:3390")
        };
        assert_eq!(file, Ok(expected));
        for link in ["rdp://pc", "RDP://pc/", "rdp:pc", "rdp://pc/?x#y"] {
            assert_eq!(parse_link(link), Ok(plain("pc")), "{link}");
        }
        let file = parse_link("rdp://CONTOSO%5Calice:secret@pc:3390/").unwrap();
        assert_eq!(file.username.as_deref(), Some(r"CONTOSO\alice"));
        assert_eq!(file.address, "pc:3390");
        assert!(!format!("{file:?}").contains("secret"));
        assert_eq!(parse_link("rdp://[fe80::1]:3390").unwrap().address, "[fe80::1]:3390");
    }

    #[test]
    fn refuses_bad_links() {
        for link in ["", "rdp", "http://pc", "ms-rd:subscribe", "é", "rdé:"] {
            assert_eq!(parse_link(link), Err(RdpError::NotRdp), "{link}");
        }
        assert_eq!(parse_link("rdp://"), Err(RdpError::NoAddress));
        for link in ["rdp://%zz", "rdp://a%2", "rdp://%ff", "rdp://a%20b", "rdp://pc%0Ax"] {
            assert_eq!(parse_link(link), Err(RdpError::InvalidAddress), "{link}");
        }
    }
}
