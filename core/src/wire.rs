//! Just enough of the D-Bus wire protocol for this plugin: marshalling the few method calls it makes and reading the few
//! replies and signals it cares about. https://dbus.freedesktop.org/doc/dbus-specification.html#message-protocol
//!
//! Every message is built little-endian; incoming messages may be either. Alignment is counted from the start of the
//! header, or of the body (which itself always starts 8-aligned).

pub const METHOD_CALL: u8 = 1;
pub const METHOD_RETURN: u8 = 2;
pub const ERROR: u8 = 3;
pub const SIGNAL: u8 = 4;

pub const NO_REPLY_EXPECTED: u8 = 0x1;

/// The spec's limit on one message: anything larger means a broken stream.
pub const MAX_MESSAGE: usize = 128 << 20;

const F_PATH: u8 = 1;
const F_INTERFACE: u8 = 2;
const F_MEMBER: u8 = 3;
const F_REPLY_SERIAL: u8 = 5;
const F_DESTINATION: u8 = 6;
const F_SIGNATURE: u8 = 8;

/// Builds message bodies and headers.
#[derive(Default)]
pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn pad(&mut self, align: usize) {
        let n = self.buf.len().next_multiple_of(align);
        self.buf.resize(n, 0);
    }

    pub fn byte(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn u32(&mut self, v: u32) {
        self.pad(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i32(&mut self, v: i32) {
        self.pad(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// A string or object path. D-Bus strings cannot hold NUL, so any are dropped.
    pub fn str(&mut self, s: &str) {
        let bytes: Vec<u8> = s.bytes().filter(|&b| b != 0).collect();
        self.u32(bytes.len() as u32);
        self.buf.extend_from_slice(&bytes);
        self.buf.push(0);
    }

    /// A type signature (at most 255 bytes).
    pub fn sig(&mut self, s: &str) {
        self.buf.push(s.len() as u8);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
    }

    /// An array whose elements align to `elem_align`; `f` writes the elements.
    pub fn array(&mut self, elem_align: usize, f: impl FnOnce(&mut Self)) {
        self.pad(4);
        let at = self.buf.len();
        self.u32(0);
        self.pad(elem_align); // padding before the first element is not part of the length
        let start = self.buf.len();
        f(self);
        let len = (self.buf.len() - start) as u32;
        self.buf[at..at + 4].copy_from_slice(&len.to_le_bytes());
    }
}

/// The addressing part of an outgoing method call.
pub struct Call<'a> {
    pub dest: &'a str,
    pub path: &'a str,
    pub iface: &'a str,
    pub member: &'a str,
}

/// A complete method call message.
pub fn method_call(serial: u32, call: &Call, flags: u8, signature: &str, body: &[u8]) -> Vec<u8> {
    let mut h = Writer::default();
    h.byte(b'l');
    h.byte(METHOD_CALL);
    h.byte(flags);
    h.byte(1); // protocol version
    h.u32(body.len() as u32);
    h.u32(serial);
    h.array(8, |h| {
        let field = |h: &mut Writer, code: u8, ty: &str, val: &str| {
            h.pad(8);
            h.byte(code);
            h.sig(ty);
            if ty == "g" {
                h.sig(val)
            } else {
                h.str(val)
            }
        };
        field(h, F_PATH, "o", call.path);
        field(h, F_DESTINATION, "s", call.dest);
        field(h, F_INTERFACE, "s", call.iface);
        field(h, F_MEMBER, "s", call.member);
        if !signature.is_empty() {
            field(h, F_SIGNATURE, "g", signature);
        }
    });
    h.pad(8);
    h.buf.extend_from_slice(body);
    h.buf
}

/// The fixed first 16 bytes of every message: what is needed to know how much more to read.
pub struct Prelude {
    pub big_endian: bool,
    /// Bytes still to read after these 16: the rest of the header fields, padding and the body.
    pub remaining: usize,
}

pub fn prelude(b: &[u8; 16]) -> Option<Prelude> {
    let big_endian = match b[0] {
        b'l' => false,
        b'B' => true,
        _ => return None,
    };
    let rd = |i: usize| {
        let a = [b[i], b[i + 1], b[i + 2], b[i + 3]];
        (if big_endian { u32::from_be_bytes(a) } else { u32::from_le_bytes(a) }) as usize
    };
    let body = rd(4);
    let fields = rd(12);
    let header = (16 + fields).next_multiple_of(8);
    let total = header.checked_add(body)?;
    (total <= MAX_MESSAGE).then(|| Prelude { big_endian, remaining: total - 16 })
}

/// An incoming message: the header fields this plugin uses and the raw body.
#[derive(Debug, Default)]
pub struct Message {
    pub kind: u8,
    pub reply_serial: Option<u32>,
    pub interface: String,
    pub member: String,
    pub signature: String,
    pub body: Vec<u8>,
    pub big_endian: bool,
}

/// Reads values out of a buffer, aligning relative to its start.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    be: bool,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8], big_endian: bool) -> Self {
        Self { buf, pos: 0, be: big_endian }
    }

    fn align(&mut self, a: usize) -> Option<()> {
        self.pos = self.pos.next_multiple_of(a);
        (self.pos <= self.buf.len()).then_some(())
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.buf.get(self.pos..self.pos.checked_add(n)?)?;
        self.pos += n;
        Some(s)
    }

    pub fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.align(4)?;
        let b: [u8; 4] = self.take(4)?.try_into().ok()?;
        Some(if self.be { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    }

    pub fn bool(&mut self) -> Option<bool> {
        Some(self.u32()? != 0)
    }

    pub fn str(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        let s = self.take(n)?;
        self.take(1)?; // trailing NUL
        Some(String::from_utf8_lossy(s).into_owned())
    }

    pub fn sig(&mut self) -> Option<String> {
        let n = self.byte()? as usize;
        let s = self.take(n)?;
        self.take(1)?;
        Some(String::from_utf8_lossy(s).into_owned())
    }

    /// An `as` array.
    pub fn str_array(&mut self) -> Option<Vec<String>> {
        let n = self.u32()? as usize;
        let end = self.pos.checked_add(n)?;
        let mut out = Vec::new();
        while self.pos < end {
            out.push(self.str()?);
        }
        Some(out)
    }
}

/// Parses a whole message: the 16 prelude bytes followed by `rest`.
pub fn parse(prelude: &[u8; 16], rest: &[u8], big_endian: bool) -> Option<Message> {
    let mut whole = Vec::with_capacity(16 + rest.len());
    whole.extend_from_slice(prelude);
    whole.extend_from_slice(rest);

    let mut r = Reader::new(&whole, big_endian);
    r.take(1)?;
    let kind = r.byte()?;
    r.take(2)?;
    let body_len = r.u32()? as usize;
    r.u32()?; // serial
    let fields_len = r.u32()? as usize;
    let fields_end = 16 + fields_len;

    let mut m = Message { kind, big_endian, ..Default::default() };
    while r.pos < fields_end {
        r.align(8)?;
        if r.pos >= fields_end {
            break;
        }
        let code = r.byte()?;
        let ty = r.sig()?;
        match ty.as_str() {
            "s" | "o" => {
                let v = r.str()?;
                match code {
                    F_INTERFACE => m.interface = v,
                    F_MEMBER => m.member = v,
                    _ => {}
                }
            }
            "u" => {
                let v = r.u32()?;
                if code == F_REPLY_SERIAL {
                    m.reply_serial = Some(v);
                }
            }
            "g" => {
                let v = r.sig()?;
                if code == F_SIGNATURE {
                    m.signature = v;
                }
            }
            _ => break, // not a type the bus sends in headers: skip the rest of them
        }
    }

    let body_start = fields_end.next_multiple_of(8);
    m.body = whole.get(body_start..body_start.checked_add(body_len)?)?.to_vec();
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn array_length_excludes_leading_padding() {
        let mut w = Writer::default();
        w.array(8, |w| {
            w.pad(8);
            w.str("k");
        });
        // length (4) + pad to 8 (4) + string "k" (4 + 1 + NUL)
        assert_eq!(&w.buf[0..4], &6u32.to_le_bytes());
        assert_eq!(w.buf.len(), 14);
    }

    #[test]
    fn roundtrip_through_parser() {
        let mut body = Writer::default();
        body.str("org.freedesktop.Notifications");
        let call = Call { dest: "org.freedesktop.DBus", path: "/org/freedesktop/DBus", iface: "org.freedesktop.DBus", member: "NameHasOwner" };
        let msg = method_call(7, &call, 0, "s", &body.buf);
        assert_eq!(msg.len() % 8, (body.buf.len()) % 8);

        let pre: [u8; 16] = msg[..16].try_into().unwrap();
        let p = prelude(&pre).unwrap();
        assert_eq!(p.remaining, msg.len() - 16);
        let m = parse(&pre, &msg[16..], p.big_endian).unwrap();
        assert_eq!(m.kind, METHOD_CALL);
        assert_eq!(m.member, "NameHasOwner");
        assert_eq!(m.interface, "org.freedesktop.DBus");
        assert_eq!(m.signature, "s");
        assert_eq!(Reader::new(&m.body, false).str().unwrap(), "org.freedesktop.Notifications");
    }

    #[test]
    fn strings_drop_nul() {
        let mut w = Writer::default();
        w.str("a\0b");
        assert_eq!(w.buf, [2, 0, 0, 0, b'a', b'b', 0]);
    }

    #[test]
    fn rejects_garbage_prelude() {
        assert!(prelude(&[b'x'; 16]).is_none());
        let mut huge = [0u8; 16];
        huge[0] = b'l';
        huge[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(prelude(&huge).is_none());
    }
}
