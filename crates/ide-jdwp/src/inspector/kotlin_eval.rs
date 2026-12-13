//! Evaluates a Kotlin expression ([`ide_jvm_inspect::kotlin_expr`]) in a stopped frame by reading
//! the JVM: locals, `this` and its properties, collections, strings and boxed numbers. The standard
//! library functions the expression calls (`map`, `filter`, `sumOf`…) and its lambdas run here, on
//! the values read, so nothing runs in the VM. A call this cannot do without the VM is refused.
//!
//! Also how Kotlin values are shown: a failed `Result`, a `lazy` delegate and a boxed value class
//! read the way IDEA shows them.

use super::{LinkInspector, wire};
use crate::codec::{Value, primitive_text};
use crate::ids::ReplyIds;
use futures::future::BoxFuture;
use ide_jvm_inspect::InspectError;
use ide_jvm_inspect::kotlin_expr::{BinOp, Expr, Lambda, Lit, StrPart, parse};
use std::sync::Arc;

/// Elements read from one collection, and items a list shows.
const MAX_ELEMENTS: u32 = 10_000;
const SHOWN: usize = 100;
/// Lambda calls one evaluation may make.
const MAX_STEPS: usize = 200_000;

/// A value read from the VM or computed from such values.
#[derive(Clone, Debug)]
pub enum KValue {
    Null,
    Bool(bool),
    Int(i64),
    Long(i64),
    Double(f64),
    Char(char),
    Str(Arc<str>),
    Obj { id: u64, class: Arc<str> },
    List(Arc<Vec<KValue>>),
    Map(Arc<Vec<(KValue, KValue)>>),
    Entry(Arc<(KValue, KValue)>),
}

/// What an evaluation shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Evaluated {
    pub value: String,
    pub type_name: String,
}

fn fail(text: impl Into<String>) -> InspectError {
    InspectError::Failed(text.into())
}

fn simple(class: &str) -> &str {
    class.rsplit(['.', '$']).next().unwrap_or(class)
}

impl KValue {
    fn type_name(&self) -> String {
        match self {
            KValue::Null => "Nothing?".into(),
            KValue::Bool(_) => "Boolean".into(),
            KValue::Int(_) => "Int".into(),
            KValue::Long(_) => "Long".into(),
            KValue::Double(_) => "Double".into(),
            KValue::Char(_) => "Char".into(),
            KValue::Str(_) => "String".into(),
            KValue::Obj { class, .. } => class.to_string(),
            KValue::List(_) => "List".into(),
            KValue::Map(_) => "Map".into(),
            KValue::Entry(_) => "Map.Entry".into(),
        }
    }

    fn truthy(&self) -> Result<bool, InspectError> {
        match self {
            KValue::Bool(b) => Ok(*b),
            other => Err(fail(format!("expected a Boolean, got {}", other.type_name()))),
        }
    }

    fn as_long(&self) -> Option<i64> {
        match self {
            KValue::Int(v) | KValue::Long(v) => Some(*v),
            KValue::Char(c) => Some(*c as i64),
            _ => None,
        }
    }

    fn as_double(&self) -> Option<f64> {
        match self {
            KValue::Double(v) => Some(*v),
            other => other.as_long().map(|v| v as f64),
        }
    }

    fn is_number(&self) -> bool {
        matches!(self, KValue::Int(_) | KValue::Long(_) | KValue::Double(_))
    }
}

/// Kotlin's `toString` of a value already read in full.
fn plain(v: &KValue) -> String {
    match v {
        KValue::Null => "null".into(),
        KValue::Bool(b) => b.to_string(),
        KValue::Int(i) | KValue::Long(i) => i.to_string(),
        KValue::Double(d) => double_text(*d),
        KValue::Char(c) => c.to_string(),
        KValue::Str(s) => s.to_string(),
        KValue::Obj { id, class } => format!("{}@{id:x}", simple(class)),
        KValue::List(items) => {
            let mut parts: Vec<String> = items.iter().take(SHOWN).map(plain).collect();
            if items.len() > SHOWN {
                parts.push(format!("\u{2026} {} more", items.len() - SHOWN));
            }
            format!("[{}]", parts.join(", "))
        }
        KValue::Map(entries) => {
            let mut parts: Vec<String> =
                entries.iter().take(SHOWN).map(|(k, v)| format!("{}={}", plain(k), plain(v))).collect();
            if entries.len() > SHOWN {
                parts.push(format!("\u{2026} {} more", entries.len() - SHOWN));
            }
            format!("{{{}}}", parts.join(", "))
        }
        KValue::Entry(e) => format!("{}={}", plain(&e.0), plain(&e.1)),
    }
}

fn double_text(d: f64) -> String {
    if d.is_nan() {
        "NaN".into()
    } else if d.is_infinite() {
        if d > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else if d.fract() == 0.0 && d.abs() < 1e16 {
        format!("{d:.1}")
    } else {
        d.to_string()
    }
}

fn equal(a: &KValue, b: &KValue) -> bool {
    match (a, b) {
        (KValue::Null, KValue::Null) => true,
        (KValue::Bool(x), KValue::Bool(y)) => x == y,
        (KValue::Str(x), KValue::Str(y)) => x == y,
        (KValue::Char(x), KValue::Char(y)) => x == y,
        (KValue::Obj { id: x, .. }, KValue::Obj { id: y, .. }) => x == y,
        (KValue::List(x), KValue::List(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|(a, b)| equal(a, b)),
        (KValue::Entry(x), KValue::Entry(y)) => equal(&x.0, &y.0) && equal(&x.1, &y.1),
        (x, y) if x.is_number() && y.is_number() => match (x.as_long(), y.as_long()) {
            (Some(a), Some(b)) => a == b,
            _ => x.as_double() == y.as_double(),
        },
        _ => false,
    }
}

fn compare(a: &KValue, b: &KValue) -> Result<std::cmp::Ordering, InspectError> {
    use std::cmp::Ordering;
    match (a, b) {
        (KValue::Str(x), KValue::Str(y)) => Ok(x.cmp(y)),
        (KValue::Char(x), KValue::Char(y)) => Ok(x.cmp(y)),
        (KValue::Bool(x), KValue::Bool(y)) => Ok(x.cmp(y)),
        (x, y) if x.is_number() && y.is_number() => match (x.as_long(), y.as_long()) {
            (Some(a), Some(b)) => Ok(a.cmp(&b)),
            _ => Ok(x.as_double().unwrap_or(0.0).partial_cmp(&y.as_double().unwrap_or(0.0)).unwrap_or(Ordering::Equal)),
        },
        _ => Err(fail(format!("cannot compare {} and {}", a.type_name(), b.type_name()))),
    }
}

fn arithmetic(op: BinOp, a: &KValue, b: &KValue) -> Result<KValue, InspectError> {
    if op == BinOp::Add && (matches!(a, KValue::Str(_)) || matches!(b, KValue::Str(_))) {
        if !matches!(a, KValue::Str(_)) {
            return Err(fail("`+` with a String on the right needs a String on the left"));
        }
        return Ok(KValue::Str(format!("{}{}", plain(a), plain(b)).into()));
    }
    if let (KValue::List(x), op @ (BinOp::Add | BinOp::Sub)) = (a, op) {
        let mut items = x.as_ref().clone();
        match (op, b) {
            (BinOp::Add, KValue::List(y)) => items.extend(y.iter().cloned()),
            (BinOp::Add, item) => items.push(item.clone()),
            (_, KValue::List(y)) => items.retain(|i| !y.iter().any(|r| equal(i, r))),
            (_, item) => {
                if let Some(at) = items.iter().position(|i| equal(i, item)) {
                    items.remove(at);
                }
            }
        }
        return Ok(KValue::List(Arc::new(items)));
    }
    if let (KValue::Char(c), Some(n)) = (a, b.as_long())
        && matches!(op, BinOp::Add | BinOp::Sub)
    {
        let code = if op == BinOp::Add { *c as i64 + n } else { *c as i64 - n };
        return char::from_u32(code as u32).map(KValue::Char).ok_or_else(|| fail("not a character"));
    }
    if !a.is_number() || !b.is_number() {
        return Err(fail(format!("`{op:?}` is not defined for {} and {}", a.type_name(), b.type_name())));
    }
    if matches!(a, KValue::Double(_)) || matches!(b, KValue::Double(_)) {
        let (x, y) = (a.as_double().unwrap_or(0.0), b.as_double().unwrap_or(0.0));
        return Ok(KValue::Double(match op {
            BinOp::Add => x + y,
            BinOp::Sub => x - y,
            BinOp::Mul => x * y,
            BinOp::Div => x / y,
            _ => x % y,
        }));
    }
    let (x, y) = (a.as_long().unwrap_or(0), b.as_long().unwrap_or(0));
    let long = matches!(a, KValue::Long(_)) || matches!(b, KValue::Long(_));
    if matches!(op, BinOp::Div | BinOp::Rem) && y == 0 {
        return Err(fail("java.lang.ArithmeticException: / by zero"));
    }
    let v = match op {
        BinOp::Add => x.wrapping_add(y),
        BinOp::Sub => x.wrapping_sub(y),
        BinOp::Mul => x.wrapping_mul(y),
        BinOp::Div => x.wrapping_div(y),
        _ => x.wrapping_rem(y),
    };
    Ok(if long { KValue::Long(v) } else { KValue::Int(i64::from(v as i32)) })
}

/// The variables a lambda sees, innermost first.
#[derive(Clone, Default)]
struct Scope(Option<Arc<(String, KValue, Scope)>>);

impl Scope {
    fn with(&self, name: String, value: KValue) -> Scope {
        Scope(Some(Arc::new((name, value, self.clone()))))
    }

    fn get(&self, name: &str) -> Option<KValue> {
        let mut at = self;
        while let Some(node) = &at.0 {
            if node.0 == name {
                return Some(node.1.clone());
            }
            at = &node.2;
        }
        None
    }
}

/// The stopped frame an expression is evaluated in.
struct Frame {
    locals: Vec<(String, KValue)>,
    this: Option<KValue>,
    /// The class of the frame's method: its statics are top-level properties.
    class: u64,
    steps: std::sync::atomic::AtomicUsize,
}

type Eval<'a> = BoxFuture<'a, Result<KValue, InspectError>>;

impl LinkInspector {
    /// Evaluates `text` in frame `depth` (0 = top) of `thread`.
    pub async fn evaluate_kotlin(&self, thread: u64, depth: u32, text: &str) -> Result<Evaluated, InspectError> {
        let expr = parse(text).map_err(|e| fail(e.0))?;
        let frame = self.frame_context(thread, depth).await?;
        let value = self.eval(&frame, &Scope::default(), &expr).await?;
        Ok(Evaluated { value: self.show(&value, true).await?, type_name: value.type_name() })
    }

    /// How a local of frame `depth` of `thread` reads, for the Kotlin values the adapter shows
    /// raw: `None` when `name` is not one of them.
    pub async fn kotlin_local_display(
        &self,
        thread: u64,
        depth: u32,
        name: &str,
    ) -> Result<Option<Evaluated>, InspectError> {
        let shown = self.kotlin_locals_display(thread, depth).await?;
        Ok(shown.into_iter().find(|(n, _)| n == name).map(|(_, e)| e))
    }

    /// [`Self::kotlin_local_display`] for every local of the frame that is one of those values.
    pub async fn kotlin_locals_display(
        &self,
        thread: u64,
        depth: u32,
    ) -> Result<Vec<(String, Evaluated)>, InspectError> {
        let frame = self.frame_context(thread, depth).await?;
        let mut shown = Vec::new();
        for (name, value) in &frame.locals {
            let KValue::Obj { id, class } = value else { continue };
            if let Some(text) = self.special(*id, class).await? {
                let type_name = if name.ends_with("$delegate") { "Lazy".into() } else { simple(class).to_owned() };
                shown.push((name.clone(), Evaluated { value: text, type_name }));
            }
        }
        Ok(shown)
    }

    async fn frame_context(&self, thread: u64, depth: u32) -> Result<Frame, InspectError> {
        let sizes = self.sizes()?;
        let mut body = wire::id_body(thread, sizes.object);
        body.extend((depth as i32).to_be_bytes());
        body.extend(1i32.to_be_bytes());
        let frames = wire::frames(&self.call(11, 6, body, ReplyIds::None).await?, &sizes)?;
        let (frame, at) = *frames.first().ok_or_else(|| fail("no such frame"))?;
        let table = self.call(
            6,
            2,
            wire::two_ids_body(at.class, sizes.reference_type, at.method, sizes.method),
            ReplyIds::None,
        );
        let vars = match table.await {
            Ok(reply) => wire::variable_table(&reply)?,
            Err(_) => Vec::new(),
        };
        let live: Vec<_> =
            vars.into_iter().filter(|v| v.start <= at.index && at.index < v.start + u64::from(v.length)).collect();
        let mut locals = Vec::new();
        if !live.is_empty() {
            let mut body = wire::two_ids_body(thread, sizes.object, frame, sizes.frame);
            body.extend((live.len() as i32).to_be_bytes());
            for v in &live {
                body.extend(v.slot.to_be_bytes());
                let tag = v.signature.as_bytes().first().copied().unwrap_or(b'L');
                body.push(if tag == b'[' { b'[' } else { tag });
            }
            let values = wire::values(&self.call(16, 1, body, ReplyIds::Values).await?, &sizes)?;
            for (v, value) in live.iter().zip(values) {
                locals.push((v.name.clone(), self.load(value).await?));
            }
        }
        let body = wire::two_ids_body(thread, sizes.object, frame, sizes.frame);
        let this = match wire::tagged(&self.call(16, 3, body, ReplyIds::TaggedObject).await?, &sizes)? {
            Value::Null => None,
            value => Some(self.load(value).await?),
        };
        Ok(Frame { locals, this, class: at.class, steps: Default::default() })
    }

    /// A JDWP value as a [`KValue`]: strings and boxed numbers read through.
    fn load(&self, value: Value) -> BoxFuture<'_, Result<KValue, InspectError>> {
        Box::pin(async move {
            Ok(match value {
                Value::Null => KValue::Null,
                Value::Object { id: 0, .. } => KValue::Null,
                Value::Primitive { tag, raw } => match tag {
                    b'Z' => KValue::Bool(raw != 0),
                    b'C' => KValue::Char(char::from_u32(u32::from(raw as u16)).unwrap_or('\u{FFFD}')),
                    b'J' => KValue::Long(raw as i64),
                    b'F' => KValue::Double(f64::from(f32::from_bits(raw as u32))),
                    b'D' => KValue::Double(f64::from_bits(raw)),
                    b'B' => KValue::Int(i64::from(raw as u8 as i8)),
                    b'S' => KValue::Int(i64::from(raw as u16 as i16)),
                    b'I' => KValue::Int(i64::from(raw as u32 as i32)),
                    _ => KValue::Str(primitive_text(tag, raw).into()),
                },
                Value::Object { id, .. } => {
                    let class = self.class_name(self.class_of(id).await?).await?;
                    match class.as_str() {
                        "java.lang.String" => {
                            let sizes = self.sizes()?;
                            let text = wire::string(
                                &self.call(10, 1, wire::id_body(id, sizes.object), ReplyIds::None).await?,
                            )?;
                            KValue::Str(text.into())
                        }
                        "java.lang.Integer"
                        | "java.lang.Short"
                        | "java.lang.Byte"
                        | "java.lang.Long"
                        | "java.lang.Double"
                        | "java.lang.Float"
                        | "java.lang.Character"
                        | "java.lang.Boolean" => {
                            let inner = self.field(id, "value").await?;
                            let loaded = self.load(inner).await?;
                            match (class.as_str(), loaded) {
                                ("java.lang.Long", KValue::Int(v)) => KValue::Long(v),
                                (_, v) => v,
                            }
                        }
                        _ => KValue::Obj { id, class: class.into() },
                    }
                }
            })
        })
    }

    async fn field_value(&self, object: u64, name: &str) -> Result<Option<KValue>, InspectError> {
        match self.field_any(object, &[name]).await? {
            Some(v) => Ok(Some(self.load(v).await?)),
            None => Ok(None),
        }
    }

    async fn object_field(&self, object: u64, name: &str) -> Result<KValue, InspectError> {
        self.field_value(object, name).await?.ok_or_else(|| fail(format!("no field `{name}`")))
    }

    /// The elements of a list, set or array, `None` for anything else.
    fn elements(&self, id: u64, class: &str) -> BoxFuture<'_, Result<Option<Vec<KValue>>, InspectError>> {
        let class = class.to_owned();
        Box::pin(async move {
            if class.ends_with("[]") {
                let length = self.array_length(id).await?.min(MAX_ELEMENTS);
                let mut out = Vec::new();
                for v in self.array_elements(id, 0, length).await? {
                    out.push(self.load(v).await?);
                }
                return Ok(Some(out));
            }
            let field = |name: &'static str| self.object_field(id, name);
            Ok(Some(match class.as_str() {
                "java.util.ArrayList" | "java.util.Vector" => {
                    let size = field(if class.ends_with("Vector") { "elementCount" } else { "size" }).await?;
                    let size = size.as_long().unwrap_or(0) as usize;
                    let mut items = self.list_of(field("elementData").await?).await?;
                    items.truncate(size);
                    items
                }
                "java.util.Arrays$ArrayList" => self.list_of(field("a").await?).await?,
                "java.util.Collections$SingletonList" | "java.util.Collections$SingletonSet" => {
                    vec![field("element").await?]
                }
                "java.util.Collections$EmptyList"
                | "java.util.Collections$EmptySet"
                | "kotlin.collections.EmptyList"
                | "kotlin.collections.EmptySet" => Vec::new(),
                "java.util.ImmutableCollections$ListN" | "java.util.ImmutableCollections$SetN" => {
                    let items = self.list_of(field("elements").await?).await?;
                    items.into_iter().filter(|v| !matches!(v, KValue::Null)).collect()
                }
                "java.util.ImmutableCollections$List12" | "java.util.ImmutableCollections$Set12" => {
                    let mut out = vec![field("e0").await?];
                    let e1 = field("e1").await?;
                    if !matches!(&e1, KValue::Obj { class, .. } if &**class == "java.lang.Object") {
                        out.push(e1);
                    }
                    out
                }
                "java.util.LinkedList" => {
                    let mut out = Vec::new();
                    let mut node = field("first").await?;
                    while let KValue::Obj { id: n, .. } = node {
                        if out.len() as u32 >= MAX_ELEMENTS {
                            break;
                        }
                        out.push(self.object_field(n, "item").await?);
                        node = self.object_field(n, "next").await?;
                    }
                    out
                }
                "java.util.HashSet" | "java.util.LinkedHashSet" => match field("map").await? {
                    KValue::Obj { id: map, class } => {
                        self.entries(map, &class).await?.unwrap_or_default().into_iter().map(|(k, _)| k).collect()
                    }
                    _ => Vec::new(),
                },
                c if c.starts_with("java.util.Collections$Unmodifiable")
                    || c.starts_with("java.util.Collections$Synchronized") =>
                {
                    match field("c").await? {
                        KValue::Obj { id: inner, class } => return self.elements(inner, &class).await,
                        _ => return Ok(None),
                    }
                }
                "kotlin.ranges.IntRange" | "kotlin.ranges.LongRange" | "kotlin.ranges.CharRange" => {
                    let (first, last) = (field("first").await?, field("last").await?);
                    range(&first, &last)?.to_vec()
                }
                _ => return Ok(None),
            }))
        })
    }

    async fn list_of(&self, array: KValue) -> Result<Vec<KValue>, InspectError> {
        match array {
            KValue::Obj { id, class } => Ok(self.elements(id, &class).await?.unwrap_or_default()),
            _ => Ok(Vec::new()),
        }
    }

    /// The entries of a map, in iteration order where the map keeps one.
    async fn entries(&self, id: u64, class: &str) -> Result<Option<Vec<(KValue, KValue)>>, InspectError> {
        let field = |name: &'static str| self.object_field(id, name);
        let mut out = Vec::new();
        match class {
            "java.util.LinkedHashMap" => {
                let mut node = field("head").await?;
                while let KValue::Obj { id: n, .. } = node {
                    if out.len() as u32 >= MAX_ELEMENTS {
                        break;
                    }
                    out.push((self.object_field(n, "key").await?, self.object_field(n, "value").await?));
                    node = self.object_field(n, "after").await?;
                }
            }
            "java.util.HashMap" => {
                for bucket in self.list_of(field("table").await?).await? {
                    let mut node = bucket;
                    while let KValue::Obj { id: n, .. } = node {
                        if out.len() as u32 >= MAX_ELEMENTS {
                            break;
                        }
                        out.push((self.object_field(n, "key").await?, self.object_field(n, "value").await?));
                        node = self.object_field(n, "next").await?;
                    }
                }
            }
            "java.util.Collections$SingletonMap" => out.push((field("k").await?, field("v").await?)),
            "java.util.Collections$EmptyMap" | "kotlin.collections.EmptyMap" => {}
            "java.util.ImmutableCollections$Map1" => out.push((field("k0").await?, field("v0").await?)),
            "java.util.ImmutableCollections$MapN" => {
                let table = self.list_of(field("table").await?).await?;
                for pair in table.chunks(2) {
                    if let [k, v] = pair
                        && !matches!(k, KValue::Null)
                    {
                        out.push((k.clone(), v.clone()));
                    }
                }
            }
            c if c.starts_with("java.util.Collections$Unmodifiable") => match field("m").await? {
                KValue::Obj { id: inner, class } => return Box::pin(self.entries(inner, &class)).await,
                _ => return Ok(None),
            },
            _ => return Ok(None),
        }
        Ok(Some(out))
    }

    /// `v` as a list, reading a collection object.
    async fn as_list(&self, v: &KValue) -> Result<Option<Arc<Vec<KValue>>>, InspectError> {
        Ok(match v {
            KValue::List(items) => Some(items.clone()),
            KValue::Map(entries) => {
                Some(Arc::new(entries.iter().map(|e| KValue::Entry(Arc::new(e.clone()))).collect()))
            }
            KValue::Obj { id, class } => match self.elements(*id, class).await? {
                Some(items) => Some(Arc::new(items)),
                None => self
                    .entries(*id, class)
                    .await?
                    .map(|e| Arc::new(e.into_iter().map(|e| KValue::Entry(Arc::new(e))).collect())),
            },
            KValue::Str(_) => None,
            _ => None,
        })
    }

    async fn as_map(&self, v: &KValue) -> Result<Option<Arc<Vec<(KValue, KValue)>>>, InspectError> {
        Ok(match v {
            KValue::Map(entries) => Some(entries.clone()),
            KValue::Obj { id, class } => self.entries(*id, class).await?.map(Arc::new),
            _ => None,
        })
    }

    /// The Kotlin runtime objects shown by what they hold: a failed `Result`, a `lazy` delegate,
    /// a boxed value class. `None` for any other object.
    fn special<'a>(&'a self, id: u64, class: &'a str) -> BoxFuture<'a, Result<Option<String>, InspectError>> {
        Box::pin(async move {
            match class {
                "kotlin.Result" => {
                    let value = self.object_field(id, "value").await?;
                    let text = self.show(&value, false).await?;
                    return Ok(Some(if self.is_failure(&value) { text } else { format!("Success({text})") }));
                }
                "kotlin.Result$Failure" => {
                    let exception = self.object_field(id, "exception").await?;
                    return Ok(Some(format!("Failure({})", self.throwable_text(&exception).await?)));
                }
                "kotlin.SynchronizedLazyImpl" | "kotlin.UnsafeLazyImpl" | "kotlin.SafePublicationLazyImpl" => {
                    let value = self.object_field(id, "_value").await?;
                    if let KValue::Obj { class, .. } = &value
                        && &**class == "kotlin.UNINITIALIZED_VALUE"
                    {
                        return Ok(Some("Lazy value not initialized yet.".into()));
                    }
                    return Ok(Some(self.show(&value, true).await?));
                }
                "kotlin.InitializedLazyImpl" => {
                    let value = self.object_field(id, "value").await?;
                    return Ok(Some(self.show(&value, true).await?));
                }
                _ => {}
            }
            let cls = self.class_of(id).await?;
            let sizes = self.sizes()?;
            let methods = wire::methods(
                &self.call(2, 5, wire::id_body(cls, sizes.reference_type), ReplyIds::None).await?,
                &sizes,
            )?;
            if methods.iter().any(|m| m.name == "box-impl") {
                let fields = self.declared_fields(cls).await?;
                if let Some(f) = fields.iter().find(|f| !f.is_static) {
                    let inner = self.load(self.read_values(id, &[f.id]).await?.remove(0)).await?;
                    return Ok(Some(format!("{}({}={})", simple(class), f.name, self.show(&inner, true).await?)));
                }
            }
            Ok(None)
        })
    }

    async fn throwable_text(&self, exception: &KValue) -> Result<String, InspectError> {
        let KValue::Obj { id, class } = exception else { return Ok(plain(exception)) };
        let message = self.field_value(*id, "detailMessage").await?.unwrap_or(KValue::Null);
        Ok(match message {
            KValue::Str(m) => format!("{class}: {m}"),
            _ => class.to_string(),
        })
    }

    /// How a value reads: strings quoted at the top, collections by their elements.
    fn show<'a>(&'a self, v: &'a KValue, top: bool) -> BoxFuture<'a, Result<String, InspectError>> {
        Box::pin(async move {
            Ok(match v {
                KValue::Str(s) if top => format!("\"{s}\""),
                KValue::Char(c) if top => format!("'{c}'"),
                KValue::Obj { id, class } => {
                    if let Some(text) = self.special(*id, class).await? {
                        text
                    } else if let Some(items) = self.elements(*id, class).await? {
                        let mut parts = Vec::new();
                        for item in items.iter().take(SHOWN) {
                            parts.push(self.show(item, false).await?);
                        }
                        if items.len() > SHOWN {
                            parts.push(format!("\u{2026} {} more", items.len() - SHOWN));
                        }
                        format!("[{}]", parts.join(", "))
                    } else if let Some(entries) = self.entries(*id, class).await? {
                        let mut parts = Vec::new();
                        for (k, v) in entries.iter().take(SHOWN) {
                            parts.push(format!("{}={}", self.show(k, false).await?, self.show(v, false).await?));
                        }
                        format!("{{{}}}", parts.join(", "))
                    } else if class.ends_with("Exception") || class.ends_with("Error") {
                        self.throwable_text(v).await?
                    } else {
                        plain(v)
                    }
                }
                KValue::List(items) => {
                    let mut parts = Vec::new();
                    for item in items.iter().take(SHOWN) {
                        parts.push(self.show(item, false).await?);
                    }
                    if items.len() > SHOWN {
                        parts.push(format!("\u{2026} {} more", items.len() - SHOWN));
                    }
                    format!("[{}]", parts.join(", "))
                }
                KValue::Map(entries) => {
                    let mut parts = Vec::new();
                    for (k, v) in entries.iter().take(SHOWN) {
                        parts.push(format!("{}={}", self.show(k, false).await?, self.show(v, false).await?));
                    }
                    format!("{{{}}}", parts.join(", "))
                }
                KValue::Entry(e) => format!("{}={}", self.show(&e.0, false).await?, self.show(&e.1, false).await?),
                other => plain(other),
            })
        })
    }

    /// What a template or `toString()` gives: plain values only, objects by their content.
    async fn text_of(&self, v: &KValue) -> Result<String, InspectError> {
        match v {
            KValue::Obj { id, class } => {
                if let Some(text) = self.special(*id, class).await? {
                    return Ok(text);
                }
                if self.elements(*id, class).await?.is_some() || self.entries(*id, class).await?.is_some() {
                    return self.show(v, false).await;
                }
                Err(fail(format!("`toString()` of {} would run code in the VM", simple(class))))
            }
            KValue::List(_) | KValue::Map(_) | KValue::Entry(_) => self.show(v, false).await,
            other => Ok(plain(other)),
        }
    }

    fn eval<'a>(&'a self, f: &'a Frame, scope: &'a Scope, e: &'a Expr) -> Eval<'a> {
        Box::pin(async move {
            match e {
                Expr::Lit(lit) => Ok(match lit {
                    Lit::Null => KValue::Null,
                    Lit::Bool(b) => KValue::Bool(*b),
                    Lit::Int(i) => KValue::Int(*i),
                    Lit::Long(i) => KValue::Long(*i),
                    Lit::Double(d) => KValue::Double(*d),
                    Lit::Char(c) => KValue::Char(*c),
                }),
                Expr::Str(parts) => {
                    let mut out = String::new();
                    for part in parts {
                        match part {
                            StrPart::Text(t) => out.push_str(t),
                            StrPart::Expr(e) => {
                                let v = self.eval(f, scope, e).await?;
                                out.push_str(&self.text_of(&v).await?);
                            }
                        }
                    }
                    Ok(KValue::Str(out.into()))
                }
                Expr::This => {
                    scope.get("this").or_else(|| f.this.clone()).ok_or_else(|| fail("no `this` in a static frame"))
                }
                Expr::Name(name) => self.name(f, scope, name).await,
                Expr::Member { target, name, safe } => {
                    let t = self.eval(f, scope, target).await?;
                    if matches!(t, KValue::Null) {
                        return if *safe {
                            Ok(KValue::Null)
                        } else {
                            Err(fail(format!("`{}` is null", describe(target))))
                        };
                    }
                    self.member(&t, name).await
                }
                Expr::Call { target, name, args, lambda, safe } => {
                    let receiver = match target {
                        Some(t) => Some(self.eval(f, scope, t).await?),
                        None => None,
                    };
                    if let Some(KValue::Null) = receiver
                        && *safe
                    {
                        return Ok(KValue::Null);
                    }
                    let mut values = Vec::new();
                    for a in args {
                        values.push(self.eval(f, scope, a).await?);
                    }
                    self.call_fn(f, scope, receiver, name, values, lambda.as_ref()).await
                }
                Expr::Index { target, index } => {
                    let t = self.eval(f, scope, target).await?;
                    let i = self.eval(f, scope, index).await?;
                    self.index(&t, &i).await
                }
                Expr::Neg(inner) => match self.eval(f, scope, inner).await? {
                    KValue::Int(v) => Ok(KValue::Int(-v)),
                    KValue::Long(v) => Ok(KValue::Long(-v)),
                    KValue::Double(v) => Ok(KValue::Double(-v)),
                    other => Err(fail(format!("cannot negate {}", other.type_name()))),
                },
                Expr::Not(inner) => Ok(KValue::Bool(!self.eval(f, scope, inner).await?.truthy()?)),
                Expr::NotNull(inner) => match self.eval(f, scope, inner).await? {
                    KValue::Null => Err(fail("java.lang.NullPointerException")),
                    v => Ok(v),
                },
                Expr::Elvis(left, right) => match self.eval(f, scope, left).await? {
                    KValue::Null => self.eval(f, scope, right).await,
                    v => Ok(v),
                },
                Expr::If { cond, then, otherwise } => {
                    if self.eval(f, scope, cond).await?.truthy()? {
                        self.eval(f, scope, then).await
                    } else {
                        self.eval(f, scope, otherwise).await
                    }
                }
                Expr::In { item, range, negated } => {
                    let item = self.eval(f, scope, item).await?;
                    let range = self.eval(f, scope, range).await?;
                    let found = self.contains(&range, &item).await?;
                    Ok(KValue::Bool(found != *negated))
                }
                Expr::Is { expr, type_name, negated } => {
                    let v = self.eval(f, scope, expr).await?;
                    let is = self.is_type(&v, type_name).await?;
                    Ok(KValue::Bool(is != *negated))
                }
                Expr::Binary { op, left, right } => {
                    let l = self.eval(f, scope, left).await?;
                    match op {
                        BinOp::And if !l.truthy()? => return Ok(KValue::Bool(false)),
                        BinOp::Or if l.truthy()? => return Ok(KValue::Bool(true)),
                        _ => {}
                    }
                    let r = self.eval(f, scope, right).await?;
                    Ok(match op {
                        BinOp::And | BinOp::Or => KValue::Bool(r.truthy()?),
                        BinOp::Eq => KValue::Bool(self.equals(&l, &r).await?),
                        BinOp::Ne => KValue::Bool(!self.equals(&l, &r).await?),
                        BinOp::Same => KValue::Bool(equal(&l, &r)),
                        BinOp::NotSame => KValue::Bool(!equal(&l, &r)),
                        BinOp::Lt => KValue::Bool(compare(&l, &r)?.is_lt()),
                        BinOp::Gt => KValue::Bool(compare(&l, &r)?.is_gt()),
                        BinOp::Le => KValue::Bool(compare(&l, &r)?.is_le()),
                        BinOp::Ge => KValue::Bool(compare(&l, &r)?.is_ge()),
                        BinOp::Range => KValue::List(Arc::new(range(&l, &r)?)),
                        op => arithmetic(*op, &l, &r)?,
                    })
                }
            }
        })
    }

    /// `==`: collections by their elements, other objects by identity (`equals` would run code).
    async fn equals(&self, a: &KValue, b: &KValue) -> Result<bool, InspectError> {
        if let (KValue::Obj { .. } | KValue::List(_), KValue::Obj { .. } | KValue::List(_)) = (a, b)
            && let (Some(x), Some(y)) = (self.as_list(a).await?, self.as_list(b).await?)
        {
            return Ok(equal(&KValue::List(x), &KValue::List(y)));
        }
        Ok(equal(a, b))
    }

    async fn name(&self, f: &Frame, scope: &Scope, name: &str) -> Result<KValue, InspectError> {
        if let Some(v) = scope.get(name) {
            return Ok(v);
        }
        let local = |n: &str| f.locals.iter().rev().find(|(l, _)| l == n).map(|(_, v)| v.clone());
        if let Some(v) = local(name).or_else(|| local(&format!("${name}"))) {
            return Ok(v);
        }
        if let Some(delegate) = local(&format!("{name}$delegate")) {
            return self.delegated(&delegate).await;
        }
        // `this` of a lambda's scope function, then the frame's own `this` and its outer ones.
        let mut receivers: Vec<KValue> = scope.get("this").into_iter().collect();
        receivers.extend(f.this.clone());
        for receiver in receivers {
            let mut at = receiver;
            for _ in 0..4 {
                let KValue::Obj { id, .. } = at else { break };
                if let Some(v) = self.property(id, name).await? {
                    return Ok(v);
                }
                match self.field_value(id, "this$0").await? {
                    Some(outer) => at = outer,
                    None => break,
                }
            }
        }
        // A top-level property: a static of the file class.
        let fields = self.declared_fields(f.class).await?;
        if let Some(field) =
            fields.iter().find(|x| x.is_static && (x.name == name || x.name == format!("{name}$delegate")))
        {
            let sizes = self.sizes()?;
            let mut body = wire::id_body(f.class, sizes.reference_type);
            body.extend(1i32.to_be_bytes());
            let mut w = crate::codec::Writer::new();
            w.id(field.id, sizes.field);
            body.extend(w.into_vec());
            let value = wire::values(&self.call(2, 6, body, ReplyIds::Values).await?, &sizes)?.remove(0);
            let value = self.load(value).await?;
            return if field.name.ends_with("$delegate") { self.delegated(&value).await } else { Ok(value) };
        }
        Err(fail(format!("unresolved reference `{name}`")))
    }

    /// A Kotlin property of an object: its backing field, or what its delegate holds.
    async fn property(&self, id: u64, name: &str) -> Result<Option<KValue>, InspectError> {
        if let Some(v) = self.field_value(id, name).await? {
            return Ok(Some(v));
        }
        if let Some(d) = self.field_value(id, &format!("{name}$delegate")).await? {
            return Ok(Some(self.delegated(&d).await?));
        }
        self.field_value(id, &format!("${name}")).await
    }

    /// The value of a delegated property: what a `lazy` computed, refused when not yet computed.
    async fn delegated(&self, delegate: &KValue) -> Result<KValue, InspectError> {
        let KValue::Obj { id, class } = delegate else { return Ok(delegate.clone()) };
        match &**class {
            "kotlin.SynchronizedLazyImpl" | "kotlin.UnsafeLazyImpl" | "kotlin.SafePublicationLazyImpl" => {
                let value = self.object_field(*id, "_value").await?;
                if matches!(&value, KValue::Obj { class, .. } if &**class == "kotlin.UNINITIALIZED_VALUE") {
                    return Err(fail("Lazy value not initialized yet: computing it would run code in the VM"));
                }
                Ok(value)
            }
            "kotlin.InitializedLazyImpl" => self.object_field(*id, "value").await,
            _ => Ok(delegate.clone()),
        }
    }

    async fn member(&self, t: &KValue, name: &str) -> Result<KValue, InspectError> {
        match (t, name) {
            (KValue::Str(s), "length") => return Ok(KValue::Int(s.encode_utf16().count() as i64)),
            (KValue::Entry(e), "key" | "first") => return Ok(e.0.clone()),
            (KValue::Entry(e), "value" | "second") => return Ok(e.1.clone()),
            (KValue::Map(m), "keys") => return Ok(KValue::List(Arc::new(m.iter().map(|e| e.0.clone()).collect()))),
            (KValue::Map(m), "values") => return Ok(KValue::List(Arc::new(m.iter().map(|e| e.1.clone()).collect()))),
            (KValue::Map(m), "entries") => {
                return Ok(KValue::List(Arc::new(m.iter().map(|e| KValue::Entry(Arc::new(e.clone()))).collect())));
            }
            (KValue::Map(m), "size") => return Ok(KValue::Int(m.len() as i64)),
            (KValue::List(l), "size") => return Ok(KValue::Int(l.len() as i64)),
            (KValue::List(l), "lastIndex") => return Ok(KValue::Int(l.len() as i64 - 1)),
            (KValue::List(l), "indices") => {
                return Ok(KValue::List(Arc::new((0..l.len() as i64).map(KValue::Int).collect())));
            }
            (_, "isSuccess" | "isFailure") => {
                let failed = self.is_failure(&self.result_value(t).await?);
                return Ok(KValue::Bool(failed == (name == "isFailure")));
            }
            _ => {}
        }
        if let KValue::Obj { id, class } = t {
            if matches!(name, "size" | "lastIndex" | "indices" | "keys" | "values" | "entries") {
                if let Some(m) = self.as_map(t).await? {
                    return Box::pin(self.member(&KValue::Map(m), name)).await;
                }
                if let Some(l) = self.as_list(t).await? {
                    return Box::pin(self.member(&KValue::List(l), name)).await;
                }
            }
            if name == "value" && class.contains("Lazy") {
                return self.delegated(t).await;
            }
            if let Some(v) = self.property(*id, name).await? {
                return Ok(v);
            }
            return Err(fail(format!(
                "`{}` has no field `{name}`; getters are not called, since that would run code in the VM",
                simple(class)
            )));
        }
        Err(fail(format!("{} has no property `{name}`", t.type_name())))
    }

    /// A nullable or generic Result is boxed, unlike a direct local whose value is already unboxed.
    async fn result_value(&self, value: &KValue) -> Result<KValue, InspectError> {
        match value {
            KValue::Obj { id, class } if &**class == "kotlin.Result" => self.object_field(*id, "value").await,
            _ => Ok(value.clone()),
        }
    }

    fn is_failure(&self, v: &KValue) -> bool {
        matches!(v, KValue::Obj { class, .. } if &**class == "kotlin.Result$Failure")
    }

    async fn index(&self, t: &KValue, i: &KValue) -> Result<KValue, InspectError> {
        if let KValue::Str(s) = t {
            let at = i.as_long().ok_or_else(|| fail("a String index must be an Int"))?;
            let units: Vec<u16> = s.encode_utf16().collect();
            let unit = units
                .get(at as usize)
                .ok_or_else(|| fail(format!("index {at} out of bounds for length {}", units.len())))?;
            return Ok(KValue::Char(char::from_u32(u32::from(*unit)).unwrap_or('\u{FFFD}')));
        }
        if let Some(m) = self.as_map(t).await?
            && !matches!(t, KValue::List(_))
        {
            for (k, v) in m.iter() {
                if equal(k, i) {
                    return Ok(v.clone());
                }
            }
            return Ok(KValue::Null);
        }
        let l = self.as_list(t).await?.ok_or_else(|| fail(format!("{} cannot be indexed", t.type_name())))?;
        let at = i.as_long().ok_or_else(|| fail("an index must be an Int"))?;
        l.get(at as usize).cloned().ok_or_else(|| fail(format!("index {at} out of bounds for length {}", l.len())))
    }

    async fn contains(&self, range: &KValue, item: &KValue) -> Result<bool, InspectError> {
        if let (KValue::Str(s), KValue::Str(part)) = (range, item) {
            return Ok(s.contains(&**part));
        }
        if let (KValue::Str(s), KValue::Char(c)) = (range, item) {
            return Ok(s.contains(*c));
        }
        if let Some(m) = self.as_map(range).await?
            && !matches!(range, KValue::List(_))
        {
            return Ok(m.iter().any(|(k, _)| equal(k, item)));
        }
        let l = self
            .as_list(range)
            .await?
            .ok_or_else(|| fail(format!("`in` needs a collection, got {}", range.type_name())))?;
        Ok(l.iter().any(|x| equal(x, item)))
    }

    async fn is_type(&self, v: &KValue, type_name: &str) -> Result<bool, InspectError> {
        let simple_name = simple(type_name);
        Ok(match v {
            KValue::Null => false,
            KValue::Bool(_) => simple_name == "Boolean",
            KValue::Int(_) => matches!(simple_name, "Int" | "Number"),
            KValue::Long(_) => matches!(simple_name, "Long" | "Number"),
            KValue::Double(_) => matches!(simple_name, "Double" | "Number"),
            KValue::Char(_) => simple_name == "Char",
            KValue::Str(_) => matches!(simple_name, "String" | "CharSequence"),
            KValue::List(_) => matches!(simple_name, "List" | "Collection" | "Iterable"),
            KValue::Map(_) => simple_name == "Map",
            KValue::Entry(_) => simple_name == "Entry",
            KValue::Obj { id, .. } => {
                let class = self.class_of(*id).await?;
                let mut names = Vec::new();
                let mut at = class;
                while at != 0 && names.len() < 64 {
                    names.push(self.class_name(at).await?);
                    at = self.superclass_of(at).await?;
                }
                names.iter().any(|n| n == type_name || simple(n) == simple_name)
            }
        })
    }

    fn step(&self, f: &Frame) -> Result<(), InspectError> {
        let n = f.steps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if n > MAX_STEPS { Err(fail("the evaluation takes too many steps")) } else { Ok(()) }
    }

    /// Calls `lambda` with `args` (its parameters, or `it`).
    async fn apply(
        &self,
        f: &Frame,
        scope: &Scope,
        lambda: &Lambda,
        args: Vec<KValue>,
    ) -> Result<KValue, InspectError> {
        self.step(f)?;
        let mut inner = scope.clone();
        if lambda.params.is_empty() {
            if let Some(it) = args.into_iter().next() {
                inner = inner.with("it".into(), it);
            }
        } else {
            for (name, v) in lambda.params.iter().zip(args) {
                if name != "_" {
                    inner = inner.with(name.clone(), v);
                }
            }
        }
        self.eval(f, &inner, &lambda.body).await
    }

    async fn call_fn(
        &self,
        f: &Frame,
        scope: &Scope,
        receiver: Option<KValue>,
        name: &str,
        args: Vec<KValue>,
        lambda: Option<&Lambda>,
    ) -> Result<KValue, InspectError> {
        let need_lambda = || lambda.ok_or_else(|| fail(format!("`{name}` needs a lambda")));
        let arg = |i: usize| args.get(i).cloned().ok_or_else(|| fail(format!("`{name}` needs an argument")));
        let Some(r) = receiver else {
            return match name {
                "listOf" | "setOf" | "arrayOf" | "mutableListOf" => Ok(KValue::List(Arc::new(args))),
                "maxOf" | "minOf" if args.len() >= 2 => {
                    let mut best = args[0].clone();
                    for a in &args[1..] {
                        let ord = compare(a, &best)?;
                        if (name == "maxOf" && ord.is_gt()) || (name == "minOf" && ord.is_lt()) {
                            best = a.clone();
                        }
                    }
                    Ok(best)
                }
                "run" => self.apply(f, scope, need_lambda()?, Vec::new()).await,
                "with" => {
                    let target = arg(0)?;
                    let inner = scope.with("this".into(), target);
                    self.eval(f, &inner, &need_lambda()?.body).await
                }
                _ => Err(fail(format!("`{name}()` is not called: calling it would run code in the VM"))),
            };
        };
        // Scope functions and Result on any value.
        match name {
            "let" => return self.apply(f, scope, need_lambda()?, vec![r]).await,
            "run" => {
                let inner = scope.with("this".into(), r);
                return self.eval(f, &inner, &need_lambda()?.body).await;
            }
            "takeIf" | "takeUnless" => {
                let keep = self.apply(f, scope, need_lambda()?, vec![r.clone()]).await?.truthy()?;
                return Ok(if keep == (name == "takeIf") { r } else { KValue::Null });
            }
            "getOrNull" if args.is_empty() && !matches!(r, KValue::List(_)) && self.as_list(&r).await?.is_none() => {
                let value = self.result_value(&r).await?;
                return Ok(if self.is_failure(&value) { KValue::Null } else { value });
            }
            "exceptionOrNull" => {
                let r = self.result_value(&r).await?;
                return match &r {
                    KValue::Obj { id, .. } if self.is_failure(&r) => self.object_field(*id, "exception").await,
                    _ => Ok(KValue::Null),
                };
            }
            "getOrDefault" if self.as_map(&r).await?.is_none() => {
                let value = self.result_value(&r).await?;
                return Ok(if self.is_failure(&value) { arg(0)? } else { value });
            }
            "getOrThrow" => {
                let r = self.result_value(&r).await?;
                return match &r {
                    KValue::Obj { id, .. } if self.is_failure(&r) => {
                        let e = self.object_field(*id, "exception").await?;
                        Err(fail(self.throwable_text(&e).await?))
                    }
                    _ => Ok(r),
                };
            }
            "toString" if args.is_empty() => return Ok(KValue::Str(self.text_of(&r).await?.into())),
            "isInitialized" => {
                if let KValue::Obj { id, class } = &r
                    && class.contains("Lazy")
                {
                    let value = self.field_value(*id, "_value").await?;
                    let set =
                        !matches!(&value, Some(KValue::Obj { class, .. }) if &**class == "kotlin.UNINITIALIZED_VALUE");
                    return Ok(KValue::Bool(set));
                }
            }
            _ => {}
        }
        if let KValue::Str(s) = &r {
            return self.string_call(s, name, &args).await;
        }
        if r.is_number() || matches!(r, KValue::Char(_)) {
            return number_call(&r, name, &args);
        }
        if let Some(m) = self.as_map(&r).await?
            && !matches!(r, KValue::List(_))
        {
            match name {
                "get" | "getValue" => {
                    let key = arg(0)?;
                    let found = m.iter().find(|(k, _)| equal(k, &key)).map(|(_, v)| v.clone());
                    return match (found, name) {
                        (Some(v), _) => Ok(v),
                        (None, "get") => Ok(KValue::Null),
                        _ => Err(fail(format!(
                            "java.util.NoSuchElementException: Key {} is missing in the map.",
                            plain(&key)
                        ))),
                    };
                }
                "getOrDefault" => {
                    let key = arg(0)?;
                    return Ok(m.iter().find(|(k, _)| equal(k, &key)).map(|(_, v)| v.clone()).unwrap_or(arg(1)?));
                }
                "containsKey" => return Ok(KValue::Bool(m.iter().any(|(k, _)| equal(k, &args[0])))),
                "containsValue" => return Ok(KValue::Bool(m.iter().any(|(_, v)| equal(v, &args[0])))),
                "isEmpty" => return Ok(KValue::Bool(m.is_empty())),
                "isNotEmpty" => return Ok(KValue::Bool(!m.is_empty())),
                "toMap" => return Ok(KValue::Map(m)),
                "mapValues" | "mapKeys" | "filterKeys" | "filterValues" => {
                    let l = need_lambda()?;
                    let mut out = Vec::new();
                    for (k, v) in m.iter() {
                        let arg = match name {
                            "filterKeys" => k.clone(),
                            "filterValues" => v.clone(),
                            _ => KValue::Entry(Arc::new((k.clone(), v.clone()))),
                        };
                        let got = self.apply(f, scope, l, vec![arg]).await?;
                        match name {
                            "mapValues" => out.push((k.clone(), got)),
                            "mapKeys" => out.push((got, v.clone())),
                            _ if got.truthy()? => out.push((k.clone(), v.clone())),
                            _ => {}
                        }
                    }
                    return Ok(KValue::Map(Arc::new(out)));
                }
                _ => {}
            }
        }
        let Some(items) = self.as_list(&r).await? else {
            let class = match &r {
                KValue::Obj { class, .. } => simple(class).to_owned(),
                other => other.type_name(),
            };
            return Err(fail(format!("`{class}.{name}()` is not called: calling it would run code in the VM")));
        };
        self.list_call(f, scope, &items, name, &args, lambda).await
    }

    async fn string_call(&self, s: &str, name: &str, args: &[KValue]) -> Result<KValue, InspectError> {
        let text = |i: usize| match args.get(i) {
            Some(KValue::Str(t)) => Ok(t.to_string()),
            Some(KValue::Char(c)) => Ok(c.to_string()),
            _ => Err(fail(format!("`{name}` needs a String argument"))),
        };
        let int = |i: usize| {
            args.get(i).and_then(KValue::as_long).ok_or_else(|| fail(format!("`{name}` needs an Int argument")))
        };
        let units: Vec<u16> = s.encode_utf16().collect();
        let str_ = |v: String| Ok(KValue::Str(v.into()));
        match name {
            "uppercase" | "toUpperCase" => str_(s.to_uppercase()),
            "lowercase" | "toLowerCase" => str_(s.to_lowercase()),
            "trim" => str_(s.trim().to_owned()),
            "trimStart" => str_(s.trim_start().to_owned()),
            "trimEnd" => str_(s.trim_end().to_owned()),
            "reversed" => str_(s.chars().rev().collect()),
            "isEmpty" => Ok(KValue::Bool(s.is_empty())),
            "isNotEmpty" => Ok(KValue::Bool(!s.is_empty())),
            "isBlank" => Ok(KValue::Bool(s.trim().is_empty())),
            "isNotBlank" => Ok(KValue::Bool(!s.trim().is_empty())),
            "startsWith" => Ok(KValue::Bool(s.starts_with(&text(0)?))),
            "endsWith" => Ok(KValue::Bool(s.ends_with(&text(0)?))),
            "contains" => Ok(KValue::Bool(s.contains(&text(0)?))),
            "indexOf" => Ok(KValue::Int(s.find(&text(0)?).map_or(-1, |at| s[..at].encode_utf16().count() as i64))),
            "repeat" => str_(s.repeat(int(0)?.max(0) as usize)),
            "substring" => {
                let start = int(0)? as usize;
                let end = if args.len() > 1 { int(1)? as usize } else { units.len() };
                let part = units.get(start..end).ok_or_else(|| fail("java.lang.StringIndexOutOfBoundsException"))?;
                str_(String::from_utf16_lossy(part))
            }
            "split" => Ok(KValue::List(Arc::new(s.split(&text(0)?).map(|p| KValue::Str(p.into())).collect()))),
            "lines" => Ok(KValue::List(Arc::new(s.lines().map(|p| KValue::Str(p.into())).collect()))),
            "toInt" => s
                .trim()
                .parse()
                .map(KValue::Int)
                .map_err(|_| fail(format!("java.lang.NumberFormatException: For input string: \"{s}\""))),
            "toLong" => s
                .trim()
                .parse()
                .map(KValue::Long)
                .map_err(|_| fail(format!("java.lang.NumberFormatException: For input string: \"{s}\""))),
            "toDouble" => s
                .trim()
                .parse()
                .map(KValue::Double)
                .map_err(|_| fail(format!("java.lang.NumberFormatException: For input string: \"{s}\""))),
            "toIntOrNull" => Ok(s.trim().parse().map(KValue::Int).unwrap_or(KValue::Null)),
            "toList" | "toCharArray" => Ok(KValue::List(Arc::new(s.chars().map(KValue::Char).collect()))),
            "first" => s.chars().next().map(KValue::Char).ok_or_else(|| fail("Char sequence is empty.")),
            "last" => s.chars().last().map(KValue::Char).ok_or_else(|| fail("Char sequence is empty.")),
            "padStart" | "padEnd" => {
                let n = int(0)? as usize;
                let pad = if args.len() > 1 { text(1)? } else { " ".into() };
                let fill: String = pad.chars().cycle().take(n.saturating_sub(units.len())).collect();
                str_(if name == "padStart" { format!("{fill}{s}") } else { format!("{s}{fill}") })
            }
            "equals" => Ok(KValue::Bool(matches!(args.first(), Some(KValue::Str(t)) if **t == *s))),
            "compareTo" => Ok(KValue::Int(match s.cmp(&text(0)?) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            })),
            _ => Err(fail(format!("`String.{name}()` is not supported by the debugger's evaluator"))),
        }
    }

    async fn list_call(
        &self,
        f: &Frame,
        scope: &Scope,
        items: &Arc<Vec<KValue>>,
        name: &str,
        args: &[KValue],
        lambda: Option<&Lambda>,
    ) -> Result<KValue, InspectError> {
        let need_lambda = || lambda.ok_or_else(|| fail(format!("`{name}` needs a lambda")));
        let int = |i: usize| {
            args.get(i).and_then(KValue::as_long).ok_or_else(|| fail(format!("`{name}` needs an Int argument")))
        };
        let list = |v: Vec<KValue>| Ok(KValue::List(Arc::new(v)));
        let empty = || fail(format!("java.util.NoSuchElementException: Collection is empty. ({name})"));
        // The lambda's result for each element.
        macro_rules! each {
            () => {{
                let l = need_lambda()?;
                let mut out = Vec::with_capacity(items.len());
                for item in items.iter() {
                    out.push(self.apply(f, scope, l, vec![item.clone()]).await?);
                }
                out
            }};
        }
        macro_rules! keep {
            ($want:expr) => {{
                let l = need_lambda()?;
                let mut out = Vec::new();
                for item in items.iter() {
                    if self.apply(f, scope, l, vec![item.clone()]).await?.truthy()? == $want {
                        out.push(item.clone());
                    }
                }
                out
            }};
        }
        match name {
            "map" => list(each!()),
            "mapIndexed" => {
                let l = need_lambda()?;
                let mut out = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    out.push(self.apply(f, scope, l, vec![KValue::Int(i as i64), item.clone()]).await?);
                }
                list(out)
            }
            "mapNotNull" => list(each!().into_iter().filter(|v| !matches!(v, KValue::Null)).collect()),
            "flatMap" => {
                let mut out = Vec::new();
                for v in each!() {
                    out.extend(
                        self.as_list(&v).await?.ok_or_else(|| fail("`flatMap` needs a collection"))?.iter().cloned(),
                    );
                }
                list(out)
            }
            "flatten" => {
                let mut out = Vec::new();
                for v in items.iter() {
                    out.extend(
                        self.as_list(v).await?.ok_or_else(|| fail("`flatten` needs collections"))?.iter().cloned(),
                    );
                }
                list(out)
            }
            "filter" => list(keep!(true)),
            "filterNot" => list(keep!(false)),
            "filterNotNull" => list(items.iter().filter(|v| !matches!(v, KValue::Null)).cloned().collect()),
            "forEach" | "onEach" => Err(fail(format!("`{name}` has no value to show"))),
            "count" if lambda.is_some() => Ok(KValue::Int(keep!(true).len() as i64)),
            "count" | "size" => Ok(KValue::Int(items.len() as i64)),
            "isEmpty" => Ok(KValue::Bool(items.is_empty())),
            "isNotEmpty" => Ok(KValue::Bool(!items.is_empty())),
            "any" if lambda.is_none() => Ok(KValue::Bool(!items.is_empty())),
            "none" if lambda.is_none() => Ok(KValue::Bool(items.is_empty())),
            "any" => Ok(KValue::Bool(!keep!(true).is_empty())),
            "all" => Ok(KValue::Bool(keep!(false).is_empty())),
            "none" => Ok(KValue::Bool(keep!(true).is_empty())),
            "contains" => Ok(KValue::Bool(items.iter().any(|v| args.first().is_some_and(|a| equal(v, a))))),
            "indexOf" => Ok(KValue::Int(
                items.iter().position(|v| args.first().is_some_and(|a| equal(v, a))).map_or(-1, |i| i as i64),
            )),
            "get" | "elementAt" => {
                items.get(int(0)? as usize).cloned().ok_or_else(|| fail("java.lang.IndexOutOfBoundsException"))
            }
            "getOrNull" | "elementAtOrNull" => Ok(items.get(int(0)? as usize).cloned().unwrap_or(KValue::Null)),
            "first" | "firstOrNull" | "find" if lambda.is_some() => {
                let found = keep!(true).into_iter().next();
                found.map_or_else(|| if name == "first" { Err(empty()) } else { Ok(KValue::Null) }, Ok)
            }
            "last" | "lastOrNull" | "findLast" if lambda.is_some() => {
                let found = keep!(true).into_iter().last();
                found.map_or_else(|| if name == "last" { Err(empty()) } else { Ok(KValue::Null) }, Ok)
            }
            "first" => items.first().cloned().ok_or_else(empty),
            "last" => items.last().cloned().ok_or_else(empty),
            "firstOrNull" => Ok(items.first().cloned().unwrap_or(KValue::Null)),
            "lastOrNull" => Ok(items.last().cloned().unwrap_or(KValue::Null)),
            "single" if items.len() == 1 => Ok(items[0].clone()),
            "take" => list(items.iter().take(int(0)?.max(0) as usize).cloned().collect()),
            "drop" => list(items.iter().skip(int(0)?.max(0) as usize).cloned().collect()),
            "takeLast" => {
                list(items.iter().skip(items.len().saturating_sub(int(0)?.max(0) as usize)).cloned().collect())
            }
            "dropLast" => {
                list(items.iter().take(items.len().saturating_sub(int(0)?.max(0) as usize)).cloned().collect())
            }
            "reversed" | "asReversed" => list(items.iter().rev().cloned().collect()),
            "toList" | "toMutableList" | "asList" | "toTypedArray" | "asSequence" | "toSet" | "toMutableSet"
                if name.ends_with("Set") =>
            {
                let mut out: Vec<KValue> = Vec::new();
                for v in items.iter() {
                    if !out.iter().any(|o| equal(o, v)) {
                        out.push(v.clone());
                    }
                }
                list(out)
            }
            "toList" | "toMutableList" | "asList" | "toTypedArray" | "asSequence" | "asIterable" => {
                list(items.to_vec())
            }
            "distinct" => {
                let mut out: Vec<KValue> = Vec::new();
                for v in items.iter() {
                    if !out.iter().any(|o| equal(o, v)) {
                        out.push(v.clone());
                    }
                }
                list(out)
            }
            "sorted" | "sortedDescending" => {
                let mut out = items.to_vec();
                sort(&mut out)?;
                if name == "sortedDescending" {
                    out.reverse();
                }
                list(out)
            }
            "sortedBy" | "sortedByDescending" => {
                let keys = each!();
                let mut pairs: Vec<(KValue, KValue)> = keys.into_iter().zip(items.iter().cloned()).collect();
                let mut error = None;
                pairs.sort_by(|a, b| {
                    compare(&a.0, &b.0).unwrap_or_else(|e| {
                        error.get_or_insert(e);
                        std::cmp::Ordering::Equal
                    })
                });
                if let Some(e) = error {
                    return Err(e);
                }
                if name == "sortedByDescending" {
                    pairs.reverse();
                }
                list(pairs.into_iter().map(|p| p.1).collect())
            }
            "sum" => sum(items.iter()),
            "sumOf" => sum(each!().iter()),
            "average" => {
                let total = sum(items.iter())?.as_double().unwrap_or(0.0);
                Ok(KValue::Double(if items.is_empty() { f64::NAN } else { total / items.len() as f64 }))
            }
            "max" | "min" | "maxOrNull" | "minOrNull" => {
                let want_max = name.starts_with("max");
                let mut best: Option<KValue> = None;
                for v in items.iter() {
                    let better = match &best {
                        None => true,
                        Some(b) => {
                            let ord = compare(v, b)?;
                            if want_max { ord.is_gt() } else { ord.is_lt() }
                        }
                    };
                    if better {
                        best = Some(v.clone());
                    }
                }
                best.map_or_else(|| if name.ends_with("OrNull") { Ok(KValue::Null) } else { Err(empty()) }, Ok)
            }
            "maxOf" | "minOf" | "maxByOrNull" | "minByOrNull" | "maxBy" | "minBy" => {
                let want_max = name.starts_with("max");
                let keys = each!();
                let mut best: Option<usize> = None;
                for (i, k) in keys.iter().enumerate() {
                    let better = match best {
                        None => true,
                        Some(b) => {
                            let ord = compare(k, &keys[b])?;
                            if want_max { ord.is_gt() } else { ord.is_lt() }
                        }
                    };
                    if better {
                        best = Some(i);
                    }
                }
                match best {
                    None if name.ends_with("OrNull") => Ok(KValue::Null),
                    None => Err(empty()),
                    Some(i) if name.ends_with("Of") => Ok(keys[i].clone()),
                    Some(i) => Ok(items[i].clone()),
                }
            }
            "joinToString" => {
                let sep = match args.first() {
                    Some(KValue::Str(s)) => s.to_string(),
                    _ => ", ".into(),
                };
                let mut parts = Vec::new();
                match lambda {
                    Some(l) => {
                        for item in items.iter() {
                            let v = self.apply(f, scope, l, vec![item.clone()]).await?;
                            parts.push(self.text_of(&v).await?);
                        }
                    }
                    None => {
                        for item in items.iter() {
                            parts.push(self.text_of(item).await?);
                        }
                    }
                }
                Ok(KValue::Str(parts.join(&sep).into()))
            }
            "fold" => {
                let l = need_lambda()?;
                let mut acc = args.first().cloned().ok_or_else(|| fail("`fold` needs an initial value"))?;
                for item in items.iter() {
                    acc = self.apply(f, scope, l, vec![acc, item.clone()]).await?;
                }
                Ok(acc)
            }
            "reduce" => {
                let l = need_lambda()?;
                let mut iter = items.iter();
                let mut acc = iter.next().cloned().ok_or_else(|| fail("Empty collection can't be reduced."))?;
                for item in iter {
                    acc = self.apply(f, scope, l, vec![acc, item.clone()]).await?;
                }
                Ok(acc)
            }
            "groupBy" | "associateBy" | "associateWith" | "associate" => {
                let l = need_lambda()?;
                let mut out: Vec<(KValue, KValue)> = Vec::new();
                for item in items.iter() {
                    let got = self.apply(f, scope, l, vec![item.clone()]).await?;
                    let (key, value) = match name {
                        "associateWith" => (item.clone(), got),
                        "associate" => match got {
                            KValue::Entry(e) => (e.0.clone(), e.1.clone()),
                            _ => return Err(fail("`associate` needs a Pair")),
                        },
                        _ => (got, item.clone()),
                    };
                    match out.iter_mut().find(|(k, _)| equal(k, &key)) {
                        Some((_, KValue::List(group))) if name == "groupBy" => Arc::make_mut(group).push(value),
                        Some(slot) => slot.1 = value,
                        None if name == "groupBy" => out.push((key, KValue::List(Arc::new(vec![value])))),
                        None => out.push((key, value)),
                    }
                }
                Ok(KValue::Map(Arc::new(out)))
            }
            "partition" => {
                let yes = keep!(true);
                let no = keep!(false);
                Ok(KValue::Entry(Arc::new((KValue::List(Arc::new(yes)), KValue::List(Arc::new(no))))))
            }
            "zip" => {
                let other = self
                    .as_list(args.first().ok_or_else(|| fail("`zip` needs a collection"))?)
                    .await?
                    .ok_or_else(|| fail("`zip` needs a collection"))?;
                list(
                    items
                        .iter()
                        .zip(other.iter())
                        .map(|(a, b)| KValue::Entry(Arc::new((a.clone(), b.clone()))))
                        .collect(),
                )
            }
            "chunked" => {
                list(items.chunks(int(0)?.max(1) as usize).map(|c| KValue::List(Arc::new(c.to_vec()))).collect())
            }
            "withIndex" => list(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, v)| KValue::Entry(Arc::new((KValue::Int(i as i64), v.clone()))))
                    .collect(),
            ),
            _ => Err(fail(format!("`{name}` is not supported by the debugger's evaluator"))),
        }
    }
}

fn describe(e: &Expr) -> String {
    match e {
        Expr::Name(n) => n.clone(),
        Expr::Member { target, name, .. } => format!("{}.{name}", describe(target)),
        Expr::This => "this".into(),
        _ => "the value".into(),
    }
}

fn range(from: &KValue, to: &KValue) -> Result<Vec<KValue>, InspectError> {
    match (from, to) {
        (KValue::Char(a), KValue::Char(b)) => Ok((*a..=*b).map(KValue::Char).collect()),
        _ => {
            let (a, b) = (from.as_long(), to.as_long());
            let (Some(a), Some(b)) = (a, b) else { return Err(fail("a range needs Int bounds")) };
            if b.saturating_sub(a) > i64::from(MAX_ELEMENTS) {
                return Err(fail("the range is too long to list"));
            }
            let long = matches!(from, KValue::Long(_)) || matches!(to, KValue::Long(_));
            Ok((a..=b).map(|v| if long { KValue::Long(v) } else { KValue::Int(v) }).collect())
        }
    }
}

fn sort(items: &mut [KValue]) -> Result<(), InspectError> {
    let mut error = None;
    items.sort_by(|a, b| {
        compare(a, b).unwrap_or_else(|e| {
            error.get_or_insert(e);
            std::cmp::Ordering::Equal
        })
    });
    error.map_or(Ok(()), Err)
}

fn sum<'a>(items: impl Iterator<Item = &'a KValue>) -> Result<KValue, InspectError> {
    let mut total = KValue::Int(0);
    for v in items {
        total = arithmetic(BinOp::Add, &total, v)?;
    }
    Ok(total)
}

fn number_call(r: &KValue, name: &str, args: &[KValue]) -> Result<KValue, InspectError> {
    let other = || args.first().cloned().ok_or_else(|| fail(format!("`{name}` needs an argument")));
    match name {
        "toInt" => Ok(KValue::Int(match r {
            KValue::Double(d) => *d as i32 as i64,
            other => i64::from(other.as_long().unwrap_or(0) as i32),
        })),
        "toLong" => Ok(KValue::Long(match r {
            KValue::Double(d) => *d as i64,
            other => other.as_long().unwrap_or(0),
        })),
        "toDouble" | "toFloat" => Ok(KValue::Double(r.as_double().unwrap_or(0.0))),
        "toChar" => {
            char::from_u32(r.as_long().unwrap_or(0) as u32).map(KValue::Char).ok_or_else(|| fail("not a character"))
        }
        "code" => Ok(KValue::Int(r.as_long().unwrap_or(0))),
        "plus" => arithmetic(BinOp::Add, r, &other()?),
        "minus" => arithmetic(BinOp::Sub, r, &other()?),
        "times" => arithmetic(BinOp::Mul, r, &other()?),
        "div" => arithmetic(BinOp::Div, r, &other()?),
        "rem" => arithmetic(BinOp::Rem, r, &other()?),
        "rangeTo" => Ok(KValue::List(Arc::new(range(r, &other()?)?))),
        "coerceAtLeast" => Ok(if compare(r, &other()?)?.is_lt() { other()? } else { r.clone() }),
        "coerceAtMost" => Ok(if compare(r, &other()?)?.is_gt() { other()? } else { r.clone() }),
        "compareTo" => Ok(KValue::Int(match compare(r, &other()?)? {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        })),
        "isDigit" | "isLetter" | "isWhitespace" | "isUpperCase" | "isLowerCase" => {
            let KValue::Char(c) = r else { return Err(fail(format!("`{name}` is a Char function"))) };
            Ok(KValue::Bool(match name {
                "isDigit" => c.is_ascii_digit(),
                "isLetter" => c.is_alphabetic(),
                "isWhitespace" => c.is_whitespace(),
                "isUpperCase" => c.is_uppercase(),
                _ => c.is_lowercase(),
            }))
        }
        "uppercaseChar" | "lowercaseChar" => {
            let KValue::Char(c) = r else { return Err(fail(format!("`{name}` is a Char function"))) };
            let mapped = if name == "uppercaseChar" { c.to_uppercase().next() } else { c.to_lowercase().next() };
            Ok(KValue::Char(mapped.unwrap_or(*c)))
        }
        _ => Err(fail(format!("`{}.{name}()` is not supported by the debugger's evaluator", r.type_name()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ints(v: &[i64]) -> KValue {
        KValue::List(Arc::new(v.iter().copied().map(KValue::Int).collect()))
    }

    #[test]
    fn numbers_follow_kotlin() {
        assert!(matches!(arithmetic(BinOp::Div, &KValue::Int(7), &KValue::Int(2)).unwrap(), KValue::Int(3)));
        assert!(
            matches!(arithmetic(BinOp::Add, &KValue::Int(i64::from(i32::MAX)), &KValue::Int(1)).unwrap(), KValue::Int(v) if v == i64::from(i32::MIN))
        );
        assert!(matches!(arithmetic(BinOp::Mul, &KValue::Long(3), &KValue::Int(2)).unwrap(), KValue::Long(6)));
        assert!(
            matches!(arithmetic(BinOp::Div, &KValue::Double(1.0), &KValue::Int(4)).unwrap(), KValue::Double(v) if v == 0.25)
        );
        assert!(arithmetic(BinOp::Rem, &KValue::Int(1), &KValue::Int(0)).is_err());
        assert_eq!(plain(&arithmetic(BinOp::Add, &KValue::Str("n=".into()), &KValue::Int(2)).unwrap()), "n=2");
        assert!(arithmetic(BinOp::Add, &KValue::Int(2), &KValue::Str("x".into())).is_err());
        assert_eq!(double_text(2.0), "2.0");
        assert_eq!(double_text(0.1 + 0.2), "0.30000000000000004");
    }

    #[test]
    fn lists_show_like_kotlins_to_string() {
        assert_eq!(plain(&ints(&[2, 4, 6])), "[2, 4, 6]");
        let map = KValue::Map(Arc::new(vec![(KValue::Str("a".into()), KValue::Int(1))]));
        assert_eq!(plain(&map), "{a=1}");
        let long: Vec<i64> = (0..150).collect();
        assert!(plain(&ints(&long)).ends_with("\u{2026} 50 more]"));
        assert!(equal(&ints(&[1, 2]), &ints(&[1, 2])) && !equal(&ints(&[1, 2]), &ints(&[2, 1])));
        assert!(equal(&KValue::Int(2), &KValue::Long(2)) && equal(&KValue::Int(2), &KValue::Double(2.0)));
        assert_eq!(range(&KValue::Int(1), &KValue::Int(3)).unwrap().len(), 3);
        assert!(sum([KValue::Int(1), KValue::Long(2)].iter()).unwrap().as_long() == Some(3));
    }

    #[test]
    fn scopes_find_the_innermost_name() {
        let s = Scope::default()
            .with("it".into(), KValue::Int(1))
            .with("x".into(), KValue::Int(2))
            .with("it".into(), KValue::Int(3));
        assert!(matches!(s.get("it"), Some(KValue::Int(3))));
        assert!(matches!(s.get("x"), Some(KValue::Int(2))));
        assert!(s.get("y").is_none());
    }
}
