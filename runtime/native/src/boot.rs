use crate::{Error, u32_at, u64_at};

/// Validated initial snapshot. Names are not proof of current authority.
pub struct Boot<'a> {
    data: &'a [u8],
    env: usize,
    caps: usize,
    strings: usize,
}

fn protocol(name: &[u8]) -> bool {
    let mut parts = name.split(|b| *b == b'@');
    let Some(path) = parts.next() else {
        return false;
    };
    let Some(version) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    let mut names = path.rsplit(|b| *b == b'.');
    let Some([initial, rest @ ..]) = names.next() else {
        return false;
    };
    if !initial.is_ascii_uppercase()
        || !rest.iter().all(u8::is_ascii_alphanumeric)
        || names.clone().next().is_none()
    {
        return false;
    }
    if !names.all(|n| {
        n.first().is_some_and(u8::is_ascii_lowercase)
            && n.iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
    }) {
        return false;
    }
    let mut digits = version.split(|b| *b == b'.');
    digits.clone().count() == 3 && digits.all(|v| !v.is_empty() && v.iter().all(u8::is_ascii_digit))
}

impl<'a> Boot<'a> {
    /// The launcher must enforce immutable, non-executable mapping and count limits.
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        if !(64..=u32::MAX as usize).contains(&data.len())
            || &data[..8] != b"GNA1\0\0\0\0"
            || u64_at(data, 8) == 0
            || u64_at(data, 24) == 0
            || u64_at(data, 40) == 0
            || u64_at(data, 32).checked_add(u64_at(data, 40)).is_none()
            || u32_at(data, 60) != 0
        {
            return Err(Error::Boot);
        }
        // Every operand is at most u32::MAX on the four 64-bit targets.
        let env = 64 + 8 * u32_at(data, 48);
        let caps = env + 16 * u32_at(data, 52);
        let strings = caps + 24 * u32_at(data, 56);
        if strings > data.len() {
            return Err(Error::Boot);
        }
        let view = Self {
            data,
            env,
            caps,
            strings,
        };
        for pos in (64..env).step_by(8) {
            view.string(pos)?;
        }
        for (start, end, stride) in [(env, caps, 16), (caps, strings, 24)] {
            for pos in (start..end).step_by(stride) {
                let key = view.string(pos)?;
                let val = view.string(pos + 8)?;
                if key.is_empty() || key.contains(&b'=') {
                    return Err(Error::Boot);
                }
                if stride == 24
                    && (!key
                        .iter()
                        .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(b))
                        || !protocol(val)
                        || u64_at(data, pos + 16) == 0)
                {
                    return Err(Error::Boot);
                }
                for previous in (start..pos).step_by(stride) {
                    if view.string(previous)? == key {
                        return Err(Error::Boot);
                    }
                }
            }
        }
        Ok(view)
    }
    fn string(&self, pos: usize) -> Result<&'a [u8], Error> {
        let start = u32_at(self.data, pos);
        let end = start + u32_at(self.data, pos + 4);
        if start < self.strings
            || self.data.get(end) != Some(&0)
            || self.data[start..end].contains(&0)
        {
            return Err(Error::Boot);
        }
        Ok(&self.data[start..end])
    }
    pub fn argument(&self, index: usize) -> Option<&'a [u8]> {
        if index >= (self.env - 64) / 8 {
            return None;
        }
        self.string(64 + 8 * index).ok()
    }
    pub fn environment(&self, key: &[u8]) -> Option<&'a [u8]> {
        for pos in (self.env..self.caps).step_by(16) {
            if self.string(pos).ok()? == key {
                return self.string(pos + 8).ok();
            }
        }
        None
    }
    pub fn handle(&self, name: &[u8], protocol: &[u8]) -> Result<u64, Error> {
        for pos in (self.caps..self.strings).step_by(24) {
            if self.string(pos)? == name && self.string(pos + 8)? == protocol {
                return Ok(u64_at(self.data, pos + 16));
            }
        }
        Err(Error::Missing)
    }
    pub fn epoch(&self) -> u64 {
        u64_at(self.data, 8)
    }
    pub fn heap(&self) -> (u64, u64, u64) {
        (
            u64_at(self.data, 24),
            u64_at(self.data, 32),
            u64_at(self.data, 40),
        )
    }
    pub fn map_base(&self) -> u64 {
        u64_at(self.data, 16)
    }
}
