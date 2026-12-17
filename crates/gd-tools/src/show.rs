//! Structural text for the tools' diagnostic dumps: [`Dbg`] prints strings quoted, sequences as `[a, b]`,
//! tuples as `(a, b)`, `Option` as the value or `None`, numbers exactly. Tool-only; the engine types print through
//! their own `Fmt` / `name()`.

use anvil_platform::borrow::Cow;
use anvil_platform::fmt::{Fmt, Sink};
use anvil_platform::string::String;
use anvil_platform::vec::Vec;

/// Text of a value inside a [`Dbg`] dump.
pub trait Show {
    fn show<S: Sink + ?Sized>(&self, out: &mut S);
}

/// `Fmt` adaptor over [`Show`].
pub struct Dbg<T>(pub T);

impl<T: Show> Fmt for Dbg<T> {
    fn fmt<S: Sink + ?Sized>(&self, out: &mut S) {
        self.0.show(out);
    }
}

/// Shows `items` as `[a, b, c]`.
pub fn list<'a, T: Show + 'a, S: Sink + ?Sized>(
    items: impl IntoIterator<Item = &'a T>,
    out: &mut S,
) {
    out.put_char('[');
    for (i, x) in items.into_iter().enumerate() {
        if i > 0 {
            out.put(", ");
        }
        x.show(out);
    }
    out.put_char(']');
}

macro_rules! via_fmt {
    ($($t:ty),*) => {$(
        impl Show for $t {
            fn show<S: Sink + ?Sized>(&self, out: &mut S) {
                self.fmt(out);
            }
        }
    )*};
}
via_fmt!(
    u8, u16, u32, u64, usize, i8, i16, i32, i64, isize, f32, f64, bool
);

impl Show for str {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put_char('"');
        for c in self.chars() {
            match c {
                '"' => out.put("\\\""),
                '\\' => out.put("\\\\"),
                '\n' => out.put("\\n"),
                c => out.put_char(c),
            }
        }
        out.put_char('"');
    }
}
impl Show for String {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        self.as_str().show(out);
    }
}
impl Show for Cow<'_, str> {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        (**self).show(out);
    }
}
impl<T: Show + ?Sized> Show for &T {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        (**self).show(out);
    }
}
impl<T: Show> Show for [T] {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        list(self, out);
    }
}
impl<T: Show, const N: usize> Show for [T; N] {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        list(self, out);
    }
}
impl<T: Show> Show for Vec<T> {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        list(self, out);
    }
}
impl<T: Show> Show for Option<T> {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        match self {
            Some(x) => x.show(out),
            None => out.put("None"),
        }
    }
}
impl<A: Show, B: Show> Show for (A, B) {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put_char('(');
        self.0.show(out);
        out.put(", ");
        self.1.show(out);
        out.put_char(')');
    }
}
impl<A: Show, B: Show, C: Show> Show for (A, B, C) {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put_char('(');
        self.0.show(out);
        out.put(", ");
        self.1.show(out);
        out.put(", ");
        self.2.show(out);
        out.put_char(')');
    }
}
impl<K: Show + Ord, V: Show> Show for anvil_platform::collections::SortedMap<K, V> {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put_char('{');
        for (i, (k, v)) in self.iter().enumerate() {
            if i > 0 {
                out.put(", ");
            }
            k.show(out);
            out.put(": ");
            v.show(out);
        }
        out.put_char('}');
    }
}

impl Show for gd_formats::map::ABBox {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put("{center: ");
        self.center.show(out);
        out.put(", half: ");
        self.half.show(out);
        out.put_char('}');
    }
}
impl Show for gd_formats::map::pathing::LayerHeader {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put("{version: ");
        self.version.show(out);
        out.put(", tile: ");
        [self.tx, self.ty, self.tlayer].show(out);
        out.put(", bmin: ");
        self.bmin.show(out);
        out.put(", bmax: ");
        self.bmax.show(out);
        out.put(", h: ");
        [self.hmin, self.hmax].show(out);
        out.put(", size: ");
        [self.width, self.height].show(out);
        out.put(", x: ");
        [self.minx, self.maxx].show(out);
        out.put_char('}');
    }
}
impl Show for gd_formats::map::sector::EnvironmentFields {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put("{fog_color: ");
        self.fog_color.show(out);
        out.put(", light_mod: ");
        self.light_mod.show(out);
        out.put(", sky_mod: ");
        self.sky_mod.show(out);
        out.put(", ground_mod: ");
        self.ground_mod.show(out);
        out.put(", fog_floats: ");
        self.fog_floats.show(out);
        out.put(", fog_ints: ");
        self.fog_ints.show(out);
        out.put_char('}');
    }
}

/// A uid / word list as zero-padded hex: `[0000abcd, ...]`.
pub struct HexWords<'a>(pub &'a [u32]);

impl Fmt for HexWords<'_> {
    fn fmt<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put_char('[');
        for (i, w) in self.0.iter().enumerate() {
            if i > 0 {
                out.put(", ");
            }
            anvil_platform::fmt::HexW(*w, 8).fmt(out);
        }
        out.put_char(']');
    }
}

impl Show for gd_formats::sym::Sym {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        self.as_str().show(out);
    }
}
impl Show for gd_formats::msh::VertexAttr {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        self.id().show(out);
    }
}
impl Show for gd_formats::msh::ParamValue {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        use gd_formats::msh::ParamValue as P;
        match self {
            P::Int(v) => v.show(out),
            P::Bool(v) => v.show(out),
            P::String(v) | P::Texture(v) => v.show(out),
            P::Float4x3(v) => v.show(out),
            P::Float4x4(v) => v.show(out),
            P::Float2(v) => v.show(out),
            P::Float3(v) => v.show(out),
            P::Float(v) => v.show(out),
            P::Float4(v) => v.show(out),
        }
    }
}
impl Show for gd_formats::anm::TrailerEvent {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        use gd_formats::anm::TrailerEventKind as K;
        out.put("frame ");
        self.frame.show(out);
        match self.what {
            K::Callback(c) => {
                out.put(" callback ");
                c.name().show(out);
            }
            K::Entity {
                create,
                entity,
                attach,
            } => {
                out.put(if create { " create " } else { " remove " });
                entity.show(out);
                out.put(" attach ");
                attach.show(out);
            }
        }
    }
}

impl Show for gd_formats::name::Name {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        self.as_str().show(out);
    }
}
impl Show for gd_formats::arz::RawValue {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        use gd_formats::arz::RawValue as V;
        match self {
            V::Int(v) => v.show(out),
            V::Float(v) => v.show(out),
            V::Str(v) => v.show(out),
            V::Bool(v) => v.show(out),
        }
    }
}
impl Show for gd_formats::pfx::Blend {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        use gd_formats::pfx::Blend as B;
        out.put(match self {
            B::Additive => "Additive",
            B::Alpha => "Alpha",
            B::Distort => "Distort",
        });
    }
}
impl Show for gd_formats::pfx::Shape {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        use gd_formats::pfx::Shape as H;
        out.put(match self {
            H::Sphere => "Sphere",
            H::Disc => "Disc",
            H::Ring => "Ring",
            H::Line => "Line",
            H::SphereSurface => "SphereSurface",
            H::Point => "Point",
        });
    }
}

impl Show for char {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put_char('\'');
        out.put_char(*self);
        out.put_char('\'');
    }
}
impl Show for gd_formats::fnt::AtlasFormat {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        use gd_formats::fnt::AtlasFormat as A;
        match self {
            A::Dxt1 => out.put("Dxt1"),
            A::Dxt3 => out.put("Dxt3"),
            A::Dxt5 => out.put("Dxt5"),
            A::Raw(c) => {
                out.put("Raw(");
                c.show(out);
                out.put_char(')');
            }
        }
    }
}
impl Show for gd_formats::ssh::ParamType {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        use gd_formats::ssh::ParamType as P;
        let name = match self {
            P::Int => "Int",
            P::Bool => "Bool",
            P::Str => "Str",
            P::Float4x3 => "Float4x3",
            P::Float4x4 => "Float4x4",
            P::VertexShader => "VertexShader",
            P::PixelShader => "PixelShader",
            P::Float2 => "Float2",
            P::Float3 => "Float3",
            P::Float => "Float",
            P::Float4 => "Float4",
            P::Texture => "Texture",
            P::Other(c) => {
                out.put("Other(");
                c.show(out);
                out.put_char(')');
                return;
            }
        };
        out.put(name);
    }
}
impl Show for gd_formats::ssh::Value {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        use gd_formats::ssh::Value as V;
        match self {
            V::Int(v) => v.show(out),
            V::Bool(v) => v.show(out),
            V::Str(v) | V::Texture(v) => v.show(out),
            V::Float(v) => v.show(out),
            V::Float2(v) => v.show(out),
            V::Float3(v) => v.show(out),
            V::Float4(v) => v.show(out),
            V::VertexShader(o) | V::PixelShader(o) => {
                out.put("shader(");
                o.bytecode.len().show(out);
                out.put(" bytes)");
            }
        }
    }
}

impl Show for gd_formats::qst::Comparator {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        use gd_formats::qst::Comparator as C;
        out.put(match self {
            C::Less => "<",
            C::LessEqual => "<=",
            C::Equal => "=",
            C::GreaterEqual => ">=",
            C::Greater => ">",
            C::NotEqual => "<>",
            C::Other(o) => {
                out.put("cmp");
                o.show(out);
                return;
            }
        });
    }
}
impl Show for gd_formats::cnv::StepType {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        use gd_formats::cnv::StepType as T;
        out.put(match self {
            T::Root => "Root",
            T::Speech => "Speech",
            T::Continue => "Continue",
            T::Accept => "Accept",
            T::Decline => "Decline",
            T::End => "End",
            T::Link => "Link",
            T::Other(o) => {
                out.put("Other");
                o.show(out);
                return;
            }
        });
    }
}
impl Show for gd_formats::qst::LuaArg {
    fn show<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put("kind=");
        self.kind.show(out);
        out.put(" flag=");
        self.flag.show(out);
        out.put(" int=");
        self.int.show(out);
        out.put(" text=");
        self.text.show(out);
    }
}

/// `name` fn and [`Show`] impl of a field-carrying enum: `Variant field=value ...`.
macro_rules! named {
    ($fn:ident, $ty:ident; $($v:ident $({$($f:ident),*})?),* $(,)?) => {
        /// The variant's name.
        pub fn $fn(x: &$ty) -> &'static str {
            match x { $($ty::$v { .. } => stringify!($v),)* }
        }
        impl Show for $ty {
            fn show<S: Sink + ?Sized>(&self, out: &mut S) {
                match self {
                    $($ty::$v { $($($f,)*)? .. } => {
                        out.put(stringify!($v));
                        $($(
                            out.put(" ");
                            out.put(stringify!($f));
                            out.put("=");
                            $f.show(out);
                        )*)?
                    })*
                }
            }
        }
    };
}

use gd_formats::qst::{Action, Condition};

named!(action_name, Action;
    BeginQuestTask { quest, task }, QuestCompleted { quest }, CompleteQuestTask { quest, task },
    GiveMoney { amount }, GiveFaction { faction, amount }, GiveItem { item, count },
    GiveLevel { amount }, GiveExperience { amount }, GiveToken { token }, RemoveToken { token },
    LuaScript { function, args }, Log { text }, PlaySound { sound }, ControllerState { value },
    GiveSkillPoint { amount }, CinematicText { tag }, GiveAttribPoint { amount },
    ScriptEvent { name }, GiveRandomItem { table, count }, GenerateRandomValue { name, min, max },
    CastSkill { skill }, UnlockFaction { faction }, SetFaction { faction, value },
    GiveDevotion { amount }, GiveTribute { amount }, UnlockTutorial { page }, PlayVideo { video, flag },
);

named!(condition_name, Condition;
    OnQuest { quest, value }, QuestTaskComplete { quest, task, value }, Experience { value },
    Level { value }, Difficulty { value }, Hardcore { value }, HasFaction { faction, value },
    HasToken { token, value }, Money { value }, HasItem { item, count, complete_only },
    KillCreature { records, count }, HasQuestObjective { quest, task, objective, value },
    LuaScript { function, args, ret_cmp, ret_type, want_bool, want_int, want_string },
    False13 { value }, OnQuestTask { quest, task, value }, UsedQuestItem { name, count },
    KillCreature16 { records, count }, Manual, ServerHasToken { token, value },
    QuestBlocked { quest, value }, AnyoneHasToken { token, value }, CheckRandomValue { name, value },
    OwnsDlc { value }, Tribute { value }, TotalDevotion { value }, HasMastery { value, flag },
    Challenge { value }, SkillToggled { skill, value }, KillClassification { classes, count },
    KillFaction { factions, count },
);
