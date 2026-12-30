// Where the game keeps the player list and the fields of a player, found in client.dll on the disk. The game
// itself is not touched here: it is a plain search through a file, done again after every update of CS2.
// Fields: the game describes its own classes, next to a pointer to the name of a field stands its offset.
// Player list: the code that stores its address looks the same in every build, the address follows it.
// Anything that isn't found exactly once counts as not found: a wrong number is worse than none.
use std::collections::HashMap;

struct Section {
    /// address in memory from the start of the module, and size there
    at: usize,
    len: usize,
    /// place in the file, and size there
    file: usize,
    file_len: usize,
}

pub struct Dll<'a> {
    d: &'a [u8],
    base: u64,
    text: Section,
    rdata: Section,
    data: Section,
}

fn num<const N: usize>(d: &[u8], at: usize) -> Option<[u8; N]> {
    d.get(at..at.checked_add(N)?)?.try_into().ok()
}
fn u16_(d: &[u8], at: usize) -> Option<usize> {
    num(d, at).map(|b| u16::from_le_bytes(b) as usize)
}
fn u32_(d: &[u8], at: usize) -> Option<usize> {
    num(d, at).map(|b| u32::from_le_bytes(b) as usize)
}
fn u64_(d: &[u8], at: usize) -> Option<u64> {
    num(d, at).map(u64::from_le_bytes)
}

impl<'a> Dll<'a> {
    pub fn new(d: &'a [u8]) -> Option<Dll<'a>> {
        let pe = u32_(d, 0x3c)?;
        if d.get(pe..pe.checked_add(4)?)? != b"PE\0\0" { return None; }
        let (count, opt) = (u16_(d, pe + 6)?, u16_(d, pe + 20)?);
        let section = |name: &[u8]| (0..count).map(|i| pe + 24 + opt + 40 * i).find_map(|h| {
            if !d.get(h..h + 8)?.starts_with(name) { return None; }
            let s = Section { len: u32_(d, h + 8)?, at: u32_(d, h + 12)?, file_len: u32_(d, h + 16)?, file: u32_(d, h + 20)? };
            (s.file.checked_add(s.file_len)? <= d.len()).then_some(s)
        });
        Some(Dll { d, base: u64_(d, pe + 24 + 24)?, text: section(b".text")?, rdata: section(b".rdata")?, data: section(b".data")? })
    }

    fn body(&self, s: &Section) -> &'a [u8] {
        &self.d[s.file..s.file + s.file_len]
    }

    /// Offsets of the fields with these names, only those that are the same everywhere the name is described
    pub fn fields<'n>(&self, names: &[&'n str]) -> HashMap<&'n str, u64> {
        // addresses of the names
        let text = self.body(&self.rdata);
        let mut at: HashMap<u64, &'n str> = HashMap::new();
        for (i, _) in text.iter().enumerate().filter(|(i, c)| **c == b'm' && (*i == 0 || text[i - 1] == 0)) {
            let rest = &text[i..];
            if let Some(n) = names.iter().find(|n| rest.starts_with(n.as_bytes()) && rest.get(n.len()) == Some(&0)) {
                at.insert(self.base + (self.rdata.at + i) as u64, n);
            }
        }
        // descriptions: pointer to the name, pointer to the type, offset
        let data = self.body(&self.data);
        let mut found: HashMap<&'n str, Option<u64>> = HashMap::new();
        for i in (0..data.len().saturating_sub(20)).step_by(8) {
            let Some(name) = u64_(data, i).and_then(|p| at.get(&p)) else { continue };
            let Some(off) = u32_(data, i + 16).map(|o| o as u64) else { continue };
            found.entry(name).and_modify(|o| if *o != Some(off) { *o = None }).or_insert(Some(off));
        }
        found.into_iter().filter_map(|(n, o)| Some((n, o.filter(|o| (1..0x10000).contains(o))?))).collect()
    }

    /// Address of the player list from the start of the module: `mov [address], rcx`, `jmp`, end of the function
    pub fn entity_list(&self) -> Option<u64> {
        let code = self.body(&self.text);
        let mut found = None;
        for (i, w) in code.windows(13).enumerate() {
            if w[..3] != [0x48, 0x89, 0x0d] || w[7] != 0xe9 || w[12] != 0xcc { continue; }
            let next = (self.text.at + i + 7) as i64;
            let to = next + i32::from_le_bytes([w[3], w[4], w[5], w[6]]) as i64;
            if to < self.data.at as i64 || to + 8 > (self.data.at + self.data.len) as i64 { continue; }
            if found.is_some_and(|f| f != to as u64) { return None; }
            found = Some(to as u64);
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny module: code at 0x1000, names at 0x2000, data at 0x3000, each section is 0x200 bytes of the file
    fn module(code: &[(usize, u32)], fields: &[(&str, u32)]) -> Vec<u8> {
        let mut d = vec![0u8; 0xa00];
        let base = 0x1_8000_0000u64;
        d[0x3c] = 0x80;
        d[0x80..0x84].copy_from_slice(b"PE\0\0");
        d[0x86] = 3;
        d[0x94] = 0xf0;
        d[0xb0..0xb8].copy_from_slice(&base.to_le_bytes());
        for (i, (name, at, len)) in [(".text", 0x1000u32, 0x200u32), (".rdata", 0x2000, 0x200), (".data", 0x3000, 0x1000)].into_iter().enumerate() {
            let h = 0x80 + 24 + 0xf0 + 40 * i;
            d[h..h + name.len()].copy_from_slice(name.as_bytes());
            for (k, v) in [len, at, 0x200, 0x400 + 0x200 * i as u32].into_iter().enumerate() {
                d[h + 8 + 4 * k..h + 12 + 4 * k].copy_from_slice(&v.to_le_bytes());
            }
        }
        for &(at, to) in code {
            let f = 0x400 + at;
            d[f..f + 3].copy_from_slice(&[0x48, 0x89, 0x0d]);
            d[f + 3..f + 7].copy_from_slice(&(to as i32 - (0x1000 + at as i32 + 7)).to_le_bytes());
            d[f + 7] = 0xe9;
            d[f + 12] = 0xcc;
        }
        let mut name_at = 1;
        for (i, (name, off)) in fields.iter().enumerate() {
            d[0x600 + name_at..0x600 + name_at + name.len()].copy_from_slice(name.as_bytes());
            let f = 0x800 + 32 * i;
            d[f..f + 8].copy_from_slice(&(base + 0x2000 + name_at as u64).to_le_bytes());
            d[f + 16..f + 20].copy_from_slice(&off.to_le_bytes());
            name_at += name.len() + 1;
        }
        d
    }

    #[test]
    fn finds_only_what_is_there_once() {
        let d = module(&[(0x10, 0x3f00)], &[("m_steamID", 1928), ("m_steamIDs", 7), ("m_iPing", 5), ("m_iPing", 6)]);
        let dll = Dll::new(&d).unwrap();
        assert_eq!(dll.entity_list(), Some(0x3f00));
        assert_eq!(dll.fields(&["m_steamID", "m_iPing", "m_iTeamNum"]), HashMap::from([("m_steamID", 1928)]));
        // the same address twice is fine, two addresses or one outside of the data are not
        assert_eq!(Dll::new(&module(&[(0x10, 0x3f00), (0x40, 0x3f00)], &[])).unwrap().entity_list(), Some(0x3f00));
        assert_eq!(Dll::new(&module(&[(0x10, 0x3f00), (0x40, 0x3e00)], &[])).unwrap().entity_list(), None);
        assert_eq!(Dll::new(&module(&[(0x10, 0x2100)], &[])).unwrap().entity_list(), None);
        // a broken file
        assert!(Dll::new(b"MZ").is_none());
        assert!(Dll::new(&d[..0x700]).is_none());
    }
}
