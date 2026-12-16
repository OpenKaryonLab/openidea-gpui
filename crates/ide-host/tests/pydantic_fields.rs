//! Pydantic `field_validator` names (`nav_pydantic_fields`, `nav_pydantic_check`) on a project on disk:
//! fields inherited through imports and re-exports, completion, the declaration a name leads to, and
//! the warning for a name no field declares.

mod common;

use ide_core::{Diagnostic, Pos, Severity};
use ide_host::{Host, ops};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const WINDOW: &str = "main";

struct Opened {
    host: Arc<Host>,
    root: PathBuf,
    _tmp: tempfile::TempDir,
}

const BASE: &str = "\
from pydantic import BaseModel


class Base(BaseModel):
    id: int
    created: str = \"\"


class Audited(Base):
    by: str
";

const PACKAGE: &str = "from .base import Audited as Audited, Base as Base\n";

const USER: &str = "\
from typing import ClassVar

import pydantic as pd
from pydantic import field_validator

from app import Audited
from app import base


class User(Audited):
    name: str
    age: int = 0
    kind: ClassVar[str] = \"user\"
    _hidden: int = 0

    @field_validator(\"name\", \"emial\")
    @classmethod
    def clean(cls, v):
        return v

    @pd.field_validator(\"id\", \"by\", \"created\", mode=\"before\")
    def inherited(cls, v):
        return v

    @field_validator(\"*\")
    def everything(cls, v):
        return v

    @field_validator(\"nope\", check_fields=False)
    def unchecked(cls, v):
        return v

    @field_validator(NAME, \"ghost\", \"kind\", \"_hidden\")
    def dynamic(cls, v):
        return v

    @field_validator(\"\")
    def typing_now(cls, v):
        return v


class Other(base.Base):
    id: str = \"\"

    @field_validator(\"id\", \"missing\")
    def check(cls, v):
        return v
";

const LOOKALIKE: &str = "\
from app.base import Base
from validators import field_validator


class A(Base):
    @field_validator(\"nonsense\")
    def f(cls, v):
        return v
";

const UNKNOWN_BASE: &str = "\
from pydantic import BaseModel, field_validator
from somewhere import Mixin


class Weird(Mixin, BaseModel):
    x: int

    @field_validator(\"whatever\")
    def f(cls, v):
        return v


class Meta(BaseModel, metaclass=Magic):
    @field_validator(\"anything\")
    def g(cls, v):
        return v
";

const CYCLE: &str = "\
from pydantic import field_validator


class A(B):
    @field_validator(\"x\")
    def f(cls, v):
        return v


class B(A):
    pass
";

const DIAMOND: &str = "\
from pydantic import BaseModel, field_validator


class Root(BaseModel):
    x: int


class A(Root):
    pass


class B(Root):
    x: str


class C(A, B):
    y: int

    @field_validator(\"x\", \"y\", \"z\")
    def f(cls, v):
        return v
";

const SETTINGS: &str = "\
from pydantic import field_validator
from pydantic_settings import BaseSettings


class Settings(BaseSettings):
    debug: bool = False

    @field_validator(\"debug\", \"debugg\")
    def f(cls, v):
        return v
";

async fn open() -> Opened {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("proj");
    let app = root.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("__init__.py"), PACKAGE).unwrap();
    for (name, text) in [
        ("base.py", BASE),
        ("user.py", USER),
        ("lookalike.py", LOOKALIKE),
        ("unknown.py", UNKNOWN_BASE),
        ("cycle.py", CYCLE),
        ("settings.py", SETTINGS),
        ("diamond.py", DIAMOND),
    ] {
        std::fs::write(app.join(name), text).unwrap();
    }
    let data = tmp.path().join("data");
    let host = Arc::new(Host::new(common::host_config(&data)));
    host.trust.decide(&root, true, false).unwrap();
    ops::project::open(&host, WINDOW, &root).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let s = ops::nav::index_status(&host, WINDOW).unwrap();
        if !s.indexing && s.files > 0 {
            break;
        }
        assert!(Instant::now() < deadline, "indexing timed out; status: {s:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Opened { host, root, _tmp: tmp }
}

/// 0-based line and UTF-16 column of the first `needle` in `text`, `skip` characters in.
fn pos_of(text: &str, needle: &str, skip: usize) -> Pos {
    let at = text.find(needle).unwrap_or_else(|| panic!("{needle:?} not found")) + skip;
    let line = text[..at].matches('\n').count();
    let col = at - text[..at].rfind('\n').map_or(0, |i| i + 1);
    Pos::new(line as u32, col as u32)
}

fn short(root: &Path, l: &ide_core::Location) -> String {
    let path = l.path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
    format!("{path}:{}", l.range.start.line + 1)
}

async fn doc(p: &Opened, rel: &str) -> ide_core::DocId {
    ops::doc::doc_open(&p.host, WINDOW, p.root.join(rel)).await.unwrap().id
}

async fn warnings(p: &Opened, rel: &str) -> Vec<(String, u32)> {
    let found = ops::nav::nav_pydantic_check(&p.host, WINDOW, doc(p, rel).await).await.unwrap();
    assert!(found.iter().all(|d: &Diagnostic| d.severity == Severity::Warning));
    found.into_iter().map(|d| (d.message, d.range.start.line + 1)).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_misspelled_name_is_flagged_once_and_inherited_fields_are_known() {
    let p = open().await;
    // `emial` and the model's own `ghost`; `id`, `by` and `created` come through the re-export of
    // `app/__init__.py` from two bases up; `kind` (ClassVar) and `_hidden` are no fields; `*`,
    // `check_fields=False` and the name held in a variable are left alone.
    let user = warnings(&p, "app/user.py").await;
    assert_eq!(
        user,
        [
            ("Field 'emial' is not declared in 'User'".to_owned(), 16),
            ("Field 'ghost' is not declared in 'User'".to_owned(), 33),
            ("Field 'kind' is not declared in 'User'".to_owned(), 33),
            ("Field '_hidden' is not declared in 'User'".to_owned(), 33),
            ("Field 'missing' is not declared in 'Other'".to_owned(), 45),
        ]
    );
    let settings = warnings(&p, "app/settings.py").await;
    assert_eq!(settings, [("Field 'debugg' is not declared in 'Settings'".to_owned(), 8)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_flagged_where_the_model_is_not_certain() {
    let p = open().await;
    // A decorator that only has the name, a base the project cannot follow, a metaclass, a cycle.
    for file in ["app/lookalike.py", "app/unknown.py", "app/cycle.py"] {
        assert!(warnings(&p, file).await.is_empty(), "{file}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_name_leads_to_the_nearest_declaration() {
    let p = open().await;
    let user = doc(&p, "app/user.py").await;
    let at = |needle: &str, skip| pos_of(USER, needle, skip);
    let go = |pos| {
        let (host, user) = (p.host.clone(), user);
        async move { ops::nav::nav_pydantic_fields(&host, WINDOW, user, pos).await.unwrap().reference }
    };
    let own = go(at("\"name\"", 2)).await.unwrap();
    assert_eq!(own.name, "name");
    assert_eq!(short(&p.root, &own.definition.unwrap()), "app/user.py:11");
    // Two bases up, behind `from app import Audited` and the package's re-export.
    let inherited = go(at("\"id\", \"by\"", 2)).await.unwrap();
    assert_eq!(short(&p.root, &inherited.definition.unwrap()), "app/base.py:5");
    let by = go(at("\"by\"", 2)).await.unwrap();
    assert_eq!(short(&p.root, &by.definition.unwrap()), "app/base.py:10");
    // The subclass's own `id` wins over the base's.
    let over = go(at("\"id\", \"missing\"", 2)).await.unwrap();
    assert_eq!(short(&p.root, &over.definition.unwrap()), "app/user.py:43");
    let missing = go(at("\"emial\"", 2)).await.unwrap();
    assert!(missing.definition.is_none());
    // Outside a validator's string there is nothing to lead anywhere.
    let outside = ops::nav::nav_pydantic_fields(&p.host, WINDOW, user, at("age: int", 1)).await.unwrap();
    assert!(outside.reference.is_none() && outside.completions.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completion_lists_the_fields_of_the_model_and_its_bases() {
    let p = open().await;
    let user = doc(&p, "app/user.py").await;
    let at = pos_of(USER, "field_validator(\"\")", "field_validator(\"".len());
    let found = ops::nav::nav_pydantic_fields(&p.host, WINDOW, user, at).await.unwrap();
    assert!(found.reference.is_none(), "an empty string names nothing yet");
    let items: Vec<(String, String)> = found.completions.unwrap().into_iter().map(|i| (i.name, i.class)).collect();
    let expected = [("name", "User"), ("age", "User"), ("by", "Audited"), ("id", "Base"), ("created", "Base")];
    assert_eq!(items, expected.map(|(n, c)| (n.to_owned(), c.to_owned())));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_nearest_declaration_follows_the_method_resolution_order() {
    let p = open().await;
    // C(A, B): B's `x` wins over Root's, which a depth-first walk would reach through A first.
    let diamond = doc(&p, "app/diamond.py").await;
    let at = pos_of(DIAMOND, "\"x\", \"y\"", 2);
    let found = ops::nav::nav_pydantic_fields(&p.host, WINDOW, diamond, at).await.unwrap();
    assert_eq!(short(&p.root, &found.reference.unwrap().definition.unwrap()), "app/diamond.py:13");
    let items = found.completions.unwrap().into_iter().map(|i| format!("{}.{}", i.class, i.name));
    let items: Vec<String> = items.collect();
    assert_eq!(items, ["C.y", "B.x"]);
    assert_eq!(warnings(&p, "app/diamond.py").await, [("Field 'z' is not declared in 'C'".to_owned(), 19)]);
}
