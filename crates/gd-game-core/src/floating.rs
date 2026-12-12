//! The arguments of a floating text's format tag (event 27's text data).

#[derive(Clone, Debug, PartialEq)]
pub enum TextArg {
    Num(f32),
    Tag(alloc::borrow::Cow<'static, str>),
}

impl Default for TextArg {
    fn default() -> Self {
        Self::Num(0.0)
    }
}

/// A floating text's arguments: at most two, kept inline (the damage texts carry two numbers).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Args {
    len: u8,
    items: [TextArg; 2],
}

impl Args {
    pub const NONE: Self = Self {
        len: 0,
        items: [TextArg::Num(0.0), TextArg::Num(0.0)],
    };

    /// The `N` (at most 2) arguments `items`.
    pub fn of<const N: usize>(items: [TextArg; N]) -> Self {
        debug_assert!(N <= 2);
        let mut a = Self::NONE;
        for (slot, item) in a.items.iter_mut().zip(items) {
            *slot = item;
        }
        a.len = N as u8;
        a
    }

    pub fn as_slice(&self) -> &[TextArg] {
        &self.items[..usize::from(self.len)]
    }
}

impl core::ops::Deref for Args {
    type Target = [TextArg];

    fn deref(&self) -> &[TextArg] {
        self.as_slice()
    }
}
