//! Micronaut: the `@Get`, `@Post`… methods of `@Controller` classes (`io.micronaut.http.annotation`), their own or
//! inherited from an interface or base class.

use super::{Annotation, Jvm, Kind, Method, join_url};
use crate::ops::routes::Endpoint;

const PACKAGE: &str = "io.micronaut.http.annotation";
const VERBS: &[&str] = &["Get", "Post", "Put", "Delete", "Patch", "Head", "Options", "Trace"];

/// A type: its file and its place there.
type At = (usize, usize);

/// A mapped method of a controller.
struct Handler<'a> {
    own: (usize, &'a Method),
    /// The method whose mapping it has: itself, or the one it overrides.
    declared: (usize, &'a Method),
}

/// `contentType` as `content-type`.
fn hyphenated(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && out.ends_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// A URI template (RFC 6570).
#[derive(Debug, Default, PartialEq)]
struct Template {
    path: String,
    variables: Vec<String>,
    /// Of `{?max,offset}`.
    query: Vec<String>,
}

/// `{id:[0-9]+}` and `{+id}` as `{id}`, `{/id}` as `/{id}`.
fn template(raw: &str) -> Template {
    let mut out = Template::default();
    let mut rest = raw;
    while let Some(at) = rest.find('{') {
        out.path.push_str(&rest[..at]);
        let mut depth = 0;
        let end = rest[at..].char_indices().find(|(_, c)| {
            depth += i32::from(*c == '{') - i32::from(*c == '}');
            depth == 0
        });
        let Some((len, _)) = end else {
            out.path.push_str(&rest[at..]);
            return out;
        };
        let inner = &rest[at + 1..at + len];
        rest = &rest[at + len + 1..];
        let operator = inner.chars().next().filter(|c| "+#./;?&".contains(*c));
        // A pattern may hold commas and braces of its own, and ends the expression.
        let list = inner[usize::from(operator.is_some())..].split(':').next().unwrap_or_default();
        let names = list.split(',').map(|n| n.trim().trim_end_matches('*')).filter(|n| !n.is_empty());
        let names: Vec<String> = names.map(str::to_owned).collect();
        match operator {
            Some('?' | '&') => out.query.extend(names),
            Some('#') => {}
            _ => {
                let separator = operator.filter(|c| "/.".contains(*c)).map(String::from).unwrap_or_default();
                let shown: Vec<String> = names.iter().map(|n| format!("{{{n}}}")).collect();
                out.path.push_str(&separator);
                out.path.push_str(&shown.join(if separator.is_empty() { "," } else { &separator }));
                out.variables.extend(names);
            }
        }
    }
    out.path.push_str(rest);
    out
}

impl Jvm<'_> {
    /// Whether an annotation is Micronaut's: Spring's and Retrofit's have the same simple names.
    fn is_micronaut(&self, file: usize, a: &Annotation) -> bool {
        let file = &self.files[file];
        let whole = format!("{PACKAGE}.{}", a.name);
        if file.src.code[a.at..].starts_with(&format!("@{whole}")) {
            return true;
        }
        let ending = format!(".{}", a.name);
        let mut explicit = file.imports.iter().filter(|i| i.ends_with(&ending)).peekable();
        if explicit.peek().is_some() {
            return explicit.any(|i| *i == whole);
        }
        file.imports.iter().any(|i| i.strip_suffix(".*") == Some(PACKAGE))
    }

    fn micronaut<'m>(&self, file: usize, annotations: &'m [Annotation], name: &str) -> Option<&'m Annotation> {
        annotations.iter().find(|a| a.name == name && self.is_micronaut(file, a))
    }

    /// The first one: Micronaut leaves out the others.
    fn micronaut_mapping<'m>(&self, (file, m): (usize, &'m Method)) -> Option<&'m Annotation> {
        let known = |name: &str| VERBS.contains(&name) || name == "CustomHttpMethod";
        m.annotations.iter().find(|a| known(&a.name) && self.is_micronaut(file, a))
    }

    /// The URIs of a mapping or a controller, `/` when it has none; `None` when they can't be read.
    fn uris(&self, file: usize, a: &Annotation) -> Option<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for names in [&["uris"][..], &["uri", "value"]] {
            for range in self.argument(file, a, names) {
                let found = self.strings(file, range);
                if found.is_empty() {
                    return None;
                }
                out.extend(found);
            }
        }
        let mut seen = std::collections::HashSet::new();
        out.retain(|uri| seen.insert(uri.clone()));
        Some(if out.is_empty() { vec!["/".to_owned()] } else { out })
    }

    /// The supertypes as Java picks a method from them: classes first, an interface before the ones it extends.
    fn lineage(&self, of: At) -> Vec<At> {
        let (classes, others): (Vec<At>, Vec<At>) =
            self.supers(of).into_iter().partition(|t| self.ty(*t).kind == Kind::Class);
        let mut interfaces: Vec<At> = Vec::new();
        for next in others {
            let extended = self.supers(next);
            let at = interfaces.iter().position(|t| extended.contains(t)).unwrap_or(interfaces.len());
            interfaces.insert(at, next);
        }
        classes.into_iter().chain(interfaces).collect()
    }

    /// The mapped methods of a controller; an override takes the annotations of the method it overrides.
    fn handlers(&self, controller: At) -> Vec<Handler<'_>> {
        let mut out = Vec::new();
        let mut seen: Vec<(usize, &Method)> = Vec::new();
        for owner in std::iter::once(controller).chain(self.lineage(controller)) {
            let file = &self.files[owner.0];
            let b = file.src.bytes();
            let has_body = |m: &Method| b.get(m.end.wrapping_sub(1)) == Some(&b'}') || b.get(m.end) == Some(&b'=');
            let interface = file.types[owner.1].kind == Kind::Interface;
            // An interface's abstract methods are served by the class that implements them.
            let methods = file.types[owner.1].methods.iter().filter(|m| !interface || has_body(m));
            let methods: Vec<_> =
                methods.map(|m| (owner.0, m)).filter(|m| !seen.iter().any(|s| self.overrides(*s, *m))).collect();
            for &own in &methods {
                let declared = if self.micronaut_mapping(own).is_some() {
                    Some(own)
                } else {
                    let inherited = self.lineage(owner).into_iter();
                    let mut inherited =
                        inherited.flat_map(|(f, t)| self.files[f].types[t].methods.iter().map(move |m| (f, m)));
                    inherited.find(|d| self.overrides(own, *d) && self.micronaut_mapping(*d).is_some())
                };
                out.extend(declared.map(|declared| Handler { own, declared }));
            }
            seen.extend(methods);
        }
        out
    }

    pub fn micronaut_routes(&self) -> Vec<Endpoint> {
        let mut out = Vec::new();
        for (f, file) in self.files.iter().enumerate().filter(|(_, file)| file.src.code.contains(PACKAGE)) {
            for (t, ty) in file.types.iter().enumerate() {
                // An abstract controller can't be created: its paths answer with an error.
                if ty.kind != Kind::Class || ty.is_abstract {
                    continue;
                }
                let controller = self.micronaut(f, &ty.annotations, "Controller");
                let Some(bases) = controller.and_then(|a| self.uris(f, a)) else { continue };
                for handler in self.handlers((f, t)) {
                    self.micronaut_route(&ty.name, &bases, &handler, &mut out);
                }
            }
        }
        out
    }

    fn micronaut_route(&self, controller: &str, bases: &[String], handler: &Handler, out: &mut Vec<Endpoint>) {
        let Handler { own, declared } = *handler;
        let Some(mapping) = self.micronaut_mapping(declared) else { return };
        let verb = if mapping.name == "CustomHttpMethod" {
            self.argument_strings(declared.0, mapping, &["method"]).into_iter().next()
        } else {
            Some(mapping.name.to_uppercase())
        };
        let Some((verb, uris)) = verb.zip(self.uris(declared.0, mapping)) else { return };
        let position = self.micronaut_mapping(own).map_or(own.1.at, |a| a.at);
        let body = [own, declared].iter().any(|(f, m)| {
            let annotations = self.annotations_in(*f, m.params.clone());
            // `@Body("name")` is one property of the body.
            self.micronaut(*f, &annotations, "Body").is_some()
        });
        let mut named = self.query(own, "QueryValue");
        for more in self.query(declared, "QueryValue") {
            if !named.iter().any(|q| q.split('=').next() == more.split('=').next()) {
                named.push(more);
            }
        }
        let mut paths = Vec::new();
        for (base, uri) in bases.iter().flat_map(|base| uris.iter().map(move |uri| (base, uri))) {
            // An empty URI is the method's name.
            let inner = if uri.is_empty() { hyphenated(&own.1.name) } else { uri.clone() };
            let (outer, inner) = (template(base), template(&inner));
            let path = join_url(&outer.path, &inner.path);
            if paths.contains(&path) {
                continue;
            }
            let variables = [outer.variables, inner.variables].concat();
            let mut query = named.clone();
            query.retain(|q| !variables.iter().any(|v| q.split('=').next() == Some(v)));
            for name in [outer.query, inner.query].concat() {
                if !query.iter().any(|q| q.split('=').next() == Some(&name)) {
                    query.push(name);
                }
            }
            let endpoint = self.endpoint("Micronaut", controller, own, position);
            out.push(Endpoint { method: verb.clone(), url: path.clone(), query, body, ..endpoint });
            paths.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::routes::RouteSource;
    use std::path::PathBuf;

    const IMPORT: &str = "import io.micronaut.http.annotation.*;\n";

    fn found(files: &[(&str, &str)]) -> Vec<Endpoint> {
        let source =
            |(p, t): &(&str, &str)| RouteSource { path: PathBuf::from(p).into(), text: t.replace("IMPORT", IMPORT) };
        let sources: Vec<_> = files.iter().map(source).collect();
        Jvm::new(&sources).micronaut_routes()
    }

    fn list(files: &[(&str, &str)]) -> Vec<String> {
        found(files).iter().map(|e| format!("{} {} {}", e.method, e.url, e.target())).collect()
    }

    fn in_class(body: &str) -> Vec<String> {
        list(&[("A.java", &format!("IMPORT@Controller(\"/users\") class A {{\n{body}\n}}"))])
    }

    #[test]
    fn uri_templates_are_read() {
        let read = |raw: &str| {
            let t = template(raw);
            (t.path, t.variables.join(" "), t.query.join(" "))
        };
        let expected = |p: &str, v: &str, q: &str| (p.to_owned(), v.to_owned(), q.to_owned());
        assert_eq!(read("/{id:[0-9]+}/{+path}"), expected("/{id}/{path}", "id path", ""));
        assert_eq!(read("{/a,b}{.ext}"), expected("/{a}/{b}.{ext}", "a b ext", ""));
        assert_eq!(read("/list{?q,max*}{&sort}{#part}"), expected("/list", "", "q max sort"));
        assert_eq!(read("/open{id"), expected("/open{id", "", ""));
    }

    #[test]
    fn every_method_is_read_with_and_without_a_path() {
        assert_eq!(
            in_class(
                r#"@Get String all() {}
        @Post("/") String save() {}
        @Put("{id}") String put(String id) {}
        @Delete(uri = "/{id}") void del(String id) {}
        @Patch(value = "/{id}") void patch(String id) {}
        @Head("/h") void head() {}
        @Options("/o") void options() {}
        @Trace("/t") void trace() {}
        @CustomHttpMethod(method = "LOCK", value = "/l") void lock() {}
        @Error void failed() {}
        void helper() {}"#
            ),
            [
                "GET /users A.all",
                "POST /users A.save",
                "PUT /users/{id} A.put",
                "DELETE /users/{id} A.del",
                "PATCH /users/{id} A.patch",
                "HEAD /users/h A.head",
                "OPTIONS /users/o A.options",
                "TRACE /users/t A.trace",
                "LOCK /users/l A.lock",
            ]
        );
        assert_eq!(
            in_class(
                r#"@Get(uris = {"/a", "/b"}) void many() {}
        @Get(value = "/v", uris = {"/w"}) void both() {}
        @Get("") void newOnes() {}
        @Get("/first") @Post("/second") void two() {}"#
            ),
            [
                "GET /users/a A.many",
                "GET /users/b A.many",
                "GET /users/w A.both",
                "GET /users/v A.both",
                "GET /users/new-ones A.newOnes",
                "GET /users/first A.two",
            ]
        );
    }

    #[test]
    fn constants_and_defaults_are_resolved_and_unknown_paths_left_out() {
        let mut files = vec![
            (
                "A.java",
                r#"IMPORT@Controller(A.ROOT + "/a") class A { static final String ROOT = "/api"; @Get("/x") void x() {} @Get(Other.PATH) void unknown() {} }"#,
            ),
            ("B.java", r#"IMPORT@Controller("${b.path:/b}") class B { @Get void x() {} }"#),
            ("C.java", r#"IMPORT@Controller(Other.PATH) class C { @Get void x() {} }"#),
        ];
        assert_eq!(list(&files), ["GET /api/a/x A.x", "GET /b B.x"]);
        files.push(("Other.java", "class Other { static final String PATH = \"/other\"; }"));
        assert_eq!(list(&files), ["GET /api/a/x A.x", "GET /api/a/other A.unknown", "GET /b B.x", "GET /other C.x"]);
    }

    #[test]
    fn mappings_are_inherited_from_interfaces_and_base_classes() {
        let files = [
            (
                "Ops.java",
                r#"package a; IMPORTpublic interface Ops { @Get("/list") String list(); @Get("/d") default String d() { return ""; } @Get("/abstract") String missing(); }"#,
            ),
            (
                "Base.java",
                r#"package a; IMPORTpublic abstract class Base { @Get("/base") public String base() {} @Get("/old") public String moved() {} }"#,
            ),
            (
                "Items.java",
                r#"package b; IMPORTimport a.*; @Controller("/items") class Items extends Base implements Ops { public String list() {} @Get("/new") public String moved() {} }"#,
            ),
        ];
        assert_eq!(
            list(&files),
            [
                "GET /items/list Items.list",
                "GET /items/new Items.moved",
                "GET /items/base Items.base",
                "GET /items/d Items.d"
            ]
        );
        // The base class's file is where its handler is.
        assert!(found(&files)[2].path.0.ends_with("Base.java"));
        let unrelated = r#"IMPORTinterface Ops { @Get("/l") String l(); }
class Base { public String l() {} }
@Controller("/a") class A extends Base implements Ops {}"#;
        assert!(list(&[("A.java", unrelated)]).is_empty());
        let abstracted = r#"IMPORT@Controller("/abs") abstract class Abs { @Get("/x") String x() {} }
@Controller("/a") class A extends Abs {}"#;
        assert_eq!(list(&[("A.java", abstracted)]), ["GET /a/x A.x"]);
    }

    #[test]
    fn overloads_are_told_from_overrides() {
        let java = r#"IMPORT
          class Base { @Get("/by-name/{name}") String find(String name) {} @Get("/n") String n(int a) {} }
          @Controller("/a") class A extends Base { @Get("/by-id/{id}") String find(Long id) {} String n(Integer a) {} }
          abstract class Crud<ID> { @Get("/{id}") abstract String one(ID id); @Get("/old") String old(ID id) {} }
          @Controller("/b") class B extends Crud<Long> { String one(Long id) {} @Get("/new") String old(Long id) {} }"#;
        assert_eq!(
            list(&[("A.java", java)]),
            [
                "GET /a/by-id/{id} A.find",
                "GET /a/n A.n",
                "GET /a/by-name/{name} A.find",
                "GET /b/{id} B.one",
                "GET /b/new B.old",
            ]
        );
        let java = r#"IMPORT
          class Base { @Get("/id/{id}") String find(UUID id) {} }
          @Controller("/a") class A extends Base { @Get("/name/{name}") String find(String name) {} }
          interface Crud<Entity extends Item<Key>, Key> { @Get("/{id}") String one(Key id); }
          @Controller("/b") class B implements Crud<User, Long> { public String one(Long id) {} }"#;
        let kotlin = r#"IMPORTinterface Ops<in Id> { @Get("/{id}") fun one(id: Id): String }
@Controller("/k") class K : Ops<Long> { override fun one(id: Long): String = "" }"#;
        assert_eq!(
            list(&[("A.java", java), ("K.kt", kotlin)]),
            ["GET /a/name/{name} A.find", "GET /a/id/{id} A.find", "GET /b/{id} B.one", "GET /k/{id} K.one"]
        );
        let java = r#"IMPORT
          interface Ops { @Get("/o") default String all() {} }
          class Base { @Get("/b") public String all() {} }
          class Mid extends Base {}
          @Controller("/a") class A extends Mid implements Ops {}
          interface V1 { @Get("/v1") String x(); }
          interface V2 extends V1 { @Get("/v2") String x(); }
          @Controller("/d") class D implements V1, V2 { public String x() {} }"#;
        assert_eq!(list(&[("A.java", java)]), ["GET /a/b A.all", "GET /d/v2 D.x"]);
    }

    #[test]
    fn kotlin_is_read_and_other_libraries_are_not() {
        let kotlin = r#"import io.micronaut.http.annotation.Controller
import io.micronaut.http.annotation.Get
@Controller("/k")
class K(private val s: S) {
  @Get(uris = ["/a", "/b/{id}"])
  suspend fun one(id: Long?) = s.one(id)
}"#;
        assert_eq!(list(&[("K.kt", kotlin)]), ["GET /k/a K.one", "GET /k/b/{id} K.one"]);
        let others = [
            (
                "Client.java",
                r#"IMPORTimport io.micronaut.http.client.annotation.Client;
@Client("/x") interface C { @Get("/y") String y(); }"#,
            ),
            (
                "Spring.java",
                r#"import org.springframework.stereotype.Controller;
import io.micronaut.http.annotation.*;
@Controller("/s") class S { @Get("/y") String y() {} }"#,
            ),
            (
                "Retrofit.java",
                r#"import io.micronaut.http.annotation.Controller;
import other.Get;
@Controller class R { @Get("/y") String y() {} }"#,
            ),
        ];
        assert!(list(&others).is_empty());
    }

    #[test]
    fn query_parameters_and_the_body_are_known() {
        let java = r#"IMPORT@Controller("/users") class Users {
  @Get("/{id}{?max}")
  String one(String id, int max, @QueryValue(value = "sort_by", defaultValue = "name") String sort, @QueryValue String id2) {}
  @Post String save(@Body User user) {}
}"#;
        let got = found(&[("U.java", java)]);
        assert_eq!(got[0].query, ["sort_by=name", "id2", "max"]);
        assert!(!got[0].body && got[1].body);
    }
}
