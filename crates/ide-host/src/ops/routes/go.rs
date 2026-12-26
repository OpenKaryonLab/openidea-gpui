//! Go routes: `net/http`'s ServeMux, Gin, Chi and Gorilla mux. A router travels through variables, struct fields,
//! parameters and results, often into another package, and takes a prefix on the way; each registration is read
//! together with every prefix its router can have. One whose path or prefix is only known at run time is left out.

use super::{Endpoint, RouteSource};
use source::{Call, Expr, ExprId, Func, FuncId, Key, Name, Program, TypeRef};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

mod source;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Framework {
    NetHttp,
    Gin,
    Chi,
    Gorilla,
}

impl Framework {
    fn name(self) -> &'static str {
        match self {
            Framework::NetHttp => "net/http",
            Framework::Gin => "Gin",
            Framework::Chi => "Chi",
            Framework::Gorilla => "Gorilla",
        }
    }
}

/// Something a router can come from, by its place in its list.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Origin {
    Expr(ExprId),
    Variable(usize),
    Func(FuncId),
    Given(usize),
    /// A new router that a call gets from a function making one each time.
    Made(usize),
}

/// Where one router serves: what it was created as, and the prefix of the groups around it.
#[derive(Clone, PartialEq, Debug)]
struct Router {
    framework: Framework,
    /// The router it is a group of, which another one may mount; none for one nothing can mount.
    base: Option<Origin>,
    /// None when only known at run time.
    prefix: Option<String>,
    /// The function that creates it: each call makes another router.
    owner: Option<FuncId>,
    /// The methods a Gorilla subrouter is limited to.
    methods: Option<Vec<Option<String>>>,
    /// A Gorilla route being built: what `PathPrefix("/x")` returns.
    route: bool,
}

impl Router {
    fn new(framework: Framework, base: Option<Origin>) -> Self {
        Router { framework, base, prefix: Some(String::new()), owner: None, methods: None, route: false }
    }

    fn within(self, path: Option<String>) -> Self {
        let prefix = self.prefix.zip(path).map(|(prefix, path)| join_path(self.framework, &prefix, &path));
        Router { prefix, ..self }
    }
}

/// A place that serves a router.
#[derive(Clone)]
struct Mount {
    /// What serves it: a router's base, or a function that calls its `ServeHTTP`.
    base: Option<Origin>,
    /// What `StripPrefix` cuts off the URL on the way; none when only known at run time.
    stripped: Option<String>,
    /// Chi's `Mount`, which hands its own routers the rest of the path and anything else all of it.
    chi: Option<(Router, Option<String>)>,
    /// The same router by the call that made it.
    same: bool,
}

#[derive(Clone)]
struct Served {
    router: Router,
    stripped: Option<String>,
}

type ServedBy = HashMap<(Option<String>, Origin), Vec<Served>>;

/// A call being looked into: what the parameters of `func` stand for in it.
struct Frame {
    func: FuncId,
    args: Vec<ExprId>,
    outer: Look,
    evaluated: RefCell<HashMap<Origin, Vec<Router>>>,
    served: RefCell<ServedBy>,
}

type Look = Option<Rc<Frame>>;

/// `dir` is none for a type of a package outside the project, `name` when only the package is known.
#[derive(Clone, PartialEq)]
struct Known {
    dir: Option<Name>,
    name: Option<Name>,
}

/// What a field or a package variable is given anywhere in the project.
struct Given {
    ty: Option<TypeRef>,
    values: Vec<ExprId>,
}

#[derive(Default)]
struct Package<'p> {
    name: Name,
    /// By name, a method's as `Type.name`.
    funcs: HashMap<String, Vec<FuncId>>,
    types: HashMap<Name, &'p source::Type>,
    consts: HashMap<Name, ExprId>,
}

/// A call that hands its arguments to a function, or a router to the callback of a Chi group.
#[derive(Clone, Copy)]
enum Caller {
    Call(ExprId),
    Group(ExprId),
}

#[derive(Clone)]
struct Callees {
    funcs: Vec<FuncId>,
    /// Not when the receiver's type is unknown and several types have the method.
    certain: bool,
}

impl Callees {
    fn of(funcs: Vec<FuncId>) -> Self {
        Callees { funcs, certain: true }
    }
}

struct Registered {
    framework: Framework,
    method: String,
    url: String,
}

const VERBS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const CHI_VERBS: [&str; 10] = ["Get", "Post", "Put", "Patch", "Delete", "Head", "Options", "Connect", "Trace", "Query"];
/// More routers than this for one expression is a program this reading doesn't fit.
const MAX_ROUTERS: usize = 64;
/// How deep routers are looked for, and anything at all: values may be defined by one another.
const MAX_DEPTH: usize = 40;
const MAX_NESTING: usize = 600;
const STACK: usize = 128 << 20;

pub(super) fn endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let is_go = |s: &&RouteSource| {
        s.path.0.extension().is_some_and(|e| e == "go") || s.path.0.file_name().is_some_and(|n| n == "go.mod")
    };
    let files: Vec<&RouteSource> = sources.iter().filter(is_go).collect();
    if files.is_empty() {
        return Vec::new();
    }
    // Routers are followed by recursion, which may go deep.
    std::thread::scope(|scope| {
        let read = std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, || read_routes(&files));
        read.ok().and_then(|thread| thread.join().ok()).unwrap_or_default()
    })
}

fn read_routes(files: &[&RouteSource]) -> Vec<Endpoint> {
    let texts: Vec<(String, &str)> =
        files.iter().map(|f| (f.path.0.to_string_lossy().replace('\\', "/"), f.text.as_str())).collect();
    let program = Program::read(&texts);
    Linker::new(&program).routes(files)
}

struct Linker<'p> {
    program: &'p Program,
    packages: HashMap<Name, Package<'p>>,
    /// The folders of `packages`, in the order of the files.
    folders: Vec<Name>,
    methods: HashMap<Name, Vec<FuncId>>,
    /// Folder and path.
    modules: Vec<(Name, Name)>,
    package_dirs: HashMap<(Name, Name), Option<Name>>,
    given: Vec<Given>,
    /// Package variables by folder and name.
    variables: HashMap<(Name, Name), usize>,
    /// Fields by the folder and name of their struct, and their own.
    fields: HashMap<(Name, Name, Name), usize>,
    callers: HashMap<FuncId, Vec<Caller>>,
    /// Functions a call may reach, its receiver's type being unknown.
    maybe_called: HashSet<FuncId>,
    mounts: HashMap<Origin, Vec<Mount>>,
    types: HashMap<Origin, Option<Known>>,
    evaluated: HashMap<Origin, Vec<Router>>,
    called: HashMap<(usize, Origin), Callees>,
    behind: ServedBy,
    behind_interface: HashMap<Origin, Vec<Known>>,
    outside: HashMap<Origin, bool>,
    made: HashMap<(ExprId, Origin), usize>,
    /// Functions that hand requests on to a router they know: `func (s *Server) ServeHTTP(…)`.
    dispatchers: HashSet<FuncId>,
    /// Those that hand on to the router they are registered on: a batch endpoint.
    loops: HashSet<Origin>,
    /// Whether a ServeMux may be behind a prefix.
    strips: bool,
    /// By whether the path Chi routes by is asked for.
    served_under: HashMap<(bool, Origin), Vec<Option<String>>>,
    depth: usize,
    nesting: usize,
}

impl<'p> Linker<'p> {
    fn new(program: &'p Program) -> Self {
        let mut linker = Linker {
            program,
            packages: HashMap::new(),
            folders: Vec::new(),
            methods: HashMap::new(),
            modules: Vec::new(),
            package_dirs: HashMap::new(),
            given: Vec::new(),
            variables: HashMap::new(),
            fields: HashMap::new(),
            callers: HashMap::new(),
            maybe_called: HashSet::new(),
            mounts: HashMap::new(),
            types: HashMap::new(),
            evaluated: HashMap::new(),
            called: HashMap::new(),
            behind: HashMap::new(),
            behind_interface: HashMap::new(),
            outside: HashMap::new(),
            made: HashMap::new(),
            dispatchers: HashSet::new(),
            loops: HashSet::new(),
            strips: false,
            served_under: HashMap::new(),
            depth: 0,
            nesting: 0,
        };
        linker.link();
        linker
    }

    fn link(&mut self) {
        let program = self.program;
        for file in &program.files {
            self.declare(file);
        }
        // Before anything asks for the type of a package variable.
        for (target, value) in program.files.iter().flat_map(|f| &f.assignments) {
            if let Some(variable) = self.package_variable(*target) {
                self.given[variable].values.push(*value);
            }
        }
        for file in &program.files {
            for (target, value) in &file.assignments {
                if let Expr::Member { of, name } = self.expr(*target) {
                    let owner = self.type_of(*of);
                    if let Some(field) = self.field(owner.as_ref(), name, 0) {
                        self.given[field].values.push(*value);
                    }
                }
            }
            for literal in &file.literals {
                self.link_literal(*literal);
            }
        }
        let calls: Vec<ExprId> = program.files.iter().flat_map(|f| f.calls.iter().copied()).collect();
        self.strips = calls.iter().any(|c| self.is_net_http(self.call(*c).callee, "StripPrefix"));
        for call in &calls {
            self.link_call(*call);
        }
        for value in program.files.iter().flat_map(|f| &f.values) {
            if matches!(self.expr(*value), Expr::Name { .. } | Expr::Imported { .. } | Expr::Member { .. }) {
                let funcs = self.callees(*value, 1).funcs;
                self.maybe_called.extend(funcs);
            }
        }
        // Before the calls on them: `s.router = s.router.PathPrefix("/api").Subrouter()`.
        let mut fields: Vec<usize> = self.fields.values().copied().collect();
        fields.sort_unstable();
        for field in &fields {
            self.given_routers(*field, true);
        }
        let mut variables: Vec<usize> = self.variables.values().copied().collect();
        variables.sort_unstable();
        for variable in variables {
            self.given_routers(variable, false);
        }
        for call in &calls {
            self.routers(*call, &None);
        }

        let mut dispatches: Vec<(ExprId, FuncId)> = Vec::new();
        for call in &calls {
            let Call { callee, within, .. } = self.call(*call);
            if let (Some(func), Expr::Member { of, name }) = (within, self.expr(*callee))
                && &**name == "ServeHTTP"
                && !self.is_parameter(*of)
            {
                dispatches.push((*of, *func));
            }
        }
        // One may hand on to another.
        loop {
            let before = self.dispatchers.len();
            self.behind.clear();
            for (of, func) in &dispatches {
                if !self.served(*of, &None, Some(String::new())).is_empty() {
                    self.dispatchers.insert(*func);
                }
            }
            if self.dispatchers.len() == before {
                break;
            }
        }
        for call in &calls {
            self.link_mount(*call);
        }
        for (of, func) in dispatches {
            for Served { router, stripped } in self.served(of, &None, Some(String::new())) {
                let Some(base) = router.base else { continue };
                if self.is_behind(Origin::Func(func), base, &mut HashSet::new()) {
                    self.loops.insert(Origin::Func(func));
                } else {
                    self.mount(base, Mount { base: Some(Origin::Func(func)), stripped, chi: None, same: false });
                }
            }
        }
    }

    fn expr(&self, id: ExprId) -> &'p Expr {
        &self.program.exprs[id]
    }

    fn call(&self, id: ExprId) -> &'p Call {
        match self.expr(id) {
            Expr::Call(call) => call,
            _ => unreachable!("only calls are listed as calls"),
        }
    }

    fn func(&self, id: FuncId) -> &'p Func {
        &self.program.funcs[id]
    }

    /// The same for each mention of a local variable.
    fn origin(&self, expr: ExprId) -> Origin {
        match self.expr(expr) {
            Expr::Local(variable) => Origin::Variable(*variable),
            _ => Origin::Expr(expr),
        }
    }

    fn is_net_http(&self, expr: ExprId, wanted: &str) -> bool {
        matches!(self.expr(expr), Expr::Imported { pkg, name, .. } if &**pkg == "net/http" && &**name == wanted)
    }

    fn mount(&mut self, base: Origin, mount: Mount) {
        self.mounts.entry(base).or_default().push(mount);
    }

    fn is_behind(&self, base: Origin, outer: Origin, seen: &mut HashSet<Origin>) -> bool {
        if base == outer {
            return true;
        }
        let mounts = self.mounts.get(&base).map(Vec::as_slice).unwrap_or_default();
        seen.insert(base) && mounts.iter().filter_map(|m| m.base).any(|base| self.is_behind(base, outer, seen))
    }

    fn routes(mut self, files: &[&RouteSource]) -> Vec<Endpoint> {
        let program = self.program;
        let mut found: Vec<(usize, usize, Registered, String, String)> = Vec::new();
        let mut file_of = HashMap::new();
        for (i, file) in program.files.iter().enumerate() {
            file_of.extend(file.calls.iter().map(|call| (*call, i)));
        }
        for call in program.files.iter().flat_map(|f| f.calls.iter().copied()) {
            let handler = self.handler_of(call);
            let (own, unknown) = self.registered(call, &None);
            let mut listed = vec![(call, handler, own)];
            let func = self.call(call).within.filter(|_| unknown);
            // `func (a *App) Get(path string, h http.HandlerFunc) { a.router.HandleFunc(path, h) }`: a route for each
            // call.
            for caller in func.and_then(|f| self.callers.get(&f)).cloned().unwrap_or_default() {
                let (Some(func), Caller::Call(caller)) = (func, caller) else { continue };
                let frame = enter(func, &self.call(caller).args, &None);
                let args = &self.call(call).args;
                let wrapped = args.iter().any(|arg| Some(*arg) != handler && self.is_parameter(*arg));
                let passed = handler.and_then(|h| self.argument(h, &frame)).map(|(arg, _)| arg);
                let inner = self.registered(call, &frame).0;
                listed.push((if wrapped { caller } else { call }, passed.unwrap_or(handler), inner));
            }
            for (at, handler, routes) in listed {
                let file = file_of[&at];
                for route in routes {
                    let (controller, method) = self.handler_name(handler, file);
                    found.push((file, self.call(at).offset, route, controller, method));
                }
            }
        }
        let mut seen = HashSet::new();
        found
            .retain(|(file, at, r, ..)| seen.insert((*file, *at, r.framework.name(), r.method.clone(), r.url.clone())));
        found.sort_by_key(|(file, at, ..)| (*file, *at));
        let endpoint = |(file, at, route, controller, method_name): (usize, usize, Registered, String, String)| {
            let RouteSource { path, text } = files[file];
            let before = &text[..text.floor_char_boundary(at)];
            let line_start = before.rfind('\n').map_or(0, |n| n + 1);
            Endpoint {
                method: route.method,
                framework: route.framework.name().to_owned(),
                url: route.url,
                controller,
                method_name,
                path: path.clone(),
                line: before.matches('\n').count() as u32,
                col: before[line_start..].encode_utf16().count() as u32,
                query: Vec::new(),
                body: false,
            }
        };
        found.into_iter().map(endpoint).collect()
    }

    // Declarations and calls

    fn declare(&mut self, file: &'p source::GoFile) {
        let dir = &file.dir;
        if let Some(module) = &file.module {
            self.modules.push((dir.clone(), module.clone()));
        }
        if !self.packages.contains_key(dir) {
            self.folders.push(dir.clone());
        }
        let package = self.packages.entry(dir.clone()).or_default();
        if package.name.is_empty() {
            package.name = file.package.clone();
        }
        for id in &file.funcs {
            let func = &self.program.funcs[*id];
            let name = func.receiver.as_ref().map_or(func.name.to_string(), |r| format!("{r}.{}", func.name));
            package.funcs.entry(name).or_default().push(*id);
            if func.receiver.is_some() {
                self.methods.entry(func.name.clone()).or_default().push(*id);
            }
        }
        package.types.extend(file.types.iter().map(|(name, ty)| (name.clone(), ty)));
        package.consts.extend(file.consts.iter().cloned());
        for (name, variable) in &file.vars {
            let source::Variable { ty, values, .. } = &self.program.vars[*variable];
            self.variables.insert((dir.clone(), name.clone()), self.given.len());
            self.given.push(Given { ty: ty.clone(), values: values.clone() });
        }
    }

    fn link_call(&mut self, id: ExprId) {
        let Call { callee, args, .. } = self.call(id);
        self.link_callers(*callee, args.len(), Caller::Call(id));
        // `r.Route("/users", func(r chi.Router) { … })`, or a function's name in its place.
        let callback = match self.expr(*callee) {
            Expr::Member { name, .. } if &**name == "Route" => args.get(1),
            Expr::Member { name, .. } if &**name == "Group" => args.first(),
            _ => None,
        };
        if let Some(callback) = callback {
            self.link_callers(*callback, 1, Caller::Group(id));
        }
    }

    fn link_callers(&mut self, callee: ExprId, args: usize, caller: Caller) {
        let Callees { funcs, certain } = self.callees(callee, args);
        for func in funcs {
            if certain {
                self.callers.entry(func).or_default().push(caller);
            } else {
                self.maybe_called.insert(func);
            }
        }
    }

    fn link_literal(&mut self, literal: ExprId) {
        let Expr::Struct { ty, fields } = self.expr(literal) else { return };
        let ty = self.resolve(ty);
        let own = self.struct_fields(Some(&ty));
        for (key, value) in fields {
            let name = match key {
                Key::Name(name) => Some(name),
                Key::Index(i) => own.get(*i).map(|f| &f.name),
            };
            if let Some(field) = name.and_then(|name| self.field(Some(&ty), name, 0)) {
                self.given[field].values.push(*value);
            }
        }
    }

    /// The functions an expression names.
    fn callees(&mut self, callee: ExprId, args: usize) -> Callees {
        let key = (args, self.origin(callee));
        if let Some(known) = self.called.get(&key) {
            return known.clone();
        }
        self.called.insert(key, Callees::of(Vec::new()));
        let found = self.nested(|this| this.find_callees(callee, args)).unwrap_or(Callees::of(Vec::new()));
        self.called.insert(key, found.clone());
        found
    }

    /// Whatever is looked for, unless it is too deep.
    fn nested<T>(&mut self, find: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if self.nesting > MAX_NESTING {
            return None;
        }
        self.nesting += 1;
        let found = find(self);
        self.nesting -= 1;
        Some(found)
    }

    fn all_callees(&mut self, values: &[ExprId], args: usize) -> Vec<FuncId> {
        values.iter().flat_map(|value| self.callees(*value, args).funcs).collect()
    }

    fn package_funcs(&self, dir: Option<&Name>, name: &str) -> Vec<FuncId> {
        dir.and_then(|dir| self.packages.get(dir)?.funcs.get(name)).cloned().unwrap_or_default()
    }

    fn find_callees(&mut self, callee: ExprId, args: usize) -> Callees {
        let program = self.program;
        match self.expr(callee) {
            Expr::Func(func) => Callees::of(vec![*func]),
            Expr::Local(variable) => Callees::of(self.all_callees(&program.vars[*variable].values, args)),
            Expr::Name { dir, name } => Callees::of(self.package_funcs(Some(dir), name)),
            // `for _, register := range []func(chi.Router){users.Routes, posts.Routes}`
            Expr::Element(of) => Callees::of(self.all_callees(self.items(*of), args)),
            // `r.Route("/users", users.Routes(db))`: the function returned.
            Expr::Call(call) => {
                let Callees { funcs, certain } = self.callees(call.callee, call.args.len());
                let returned = self.returned(&funcs, 0);
                Callees { funcs: self.all_callees(&returned, args), certain }
            }
            Expr::Imported { dir, pkg, name } => {
                let dir = self.package_dir(pkg, dir);
                Callees::of(self.package_funcs(dir.as_ref(), name))
            }
            Expr::Member { of, name } => {
                let ty = self.type_of(*of);
                if let Some(ty) = &ty {
                    if ty.dir.is_none() {
                        return Callees::of(Vec::new());
                    }
                    let own = self.method(ty, name, 0);
                    if !own.is_empty() {
                        return Callees::of(own);
                    }
                }
                let mut made: Vec<FuncId> = Vec::new();
                for each in self.concrete(*of) {
                    let methods = self.method(&each, name, 0);
                    made.extend(methods.into_iter().filter(|m| !made.contains(m)).collect::<Vec<_>>());
                }
                if !made.is_empty() {
                    return Callees::of(made);
                }
                let fits = |id: &&FuncId| {
                    let func = &program.funcs[**id];
                    let package = ty.as_ref().filter(|ty| ty.name.is_none()).and_then(|ty| ty.dir.as_ref());
                    func.params.len() == args && package.is_none_or(|dir| func.dir == *dir)
                };
                let known = self.methods.get(name).map(Vec::as_slice).unwrap_or_default();
                let funcs: Vec<FuncId> = known.iter().filter(fits).copied().collect();
                Callees { certain: funcs.len() == 1, funcs }
            }
            _ => Callees::of(Vec::new()),
        }
    }

    /// What functions return as their `index`th result.
    fn returned(&self, funcs: &[FuncId], index: usize) -> Vec<ExprId> {
        let returns = funcs.iter().flat_map(|func| &self.func(*func).returns);
        returns.filter_map(|values| values.get(index).copied()).collect()
    }

    /// The project's types behind an interface: what a constructor returns, or a list being ranged over holds.
    fn concrete(&mut self, expr: ExprId) -> Vec<Known> {
        let key = self.origin(expr);
        if let Some(known) = self.behind_interface.get(&key) {
            return known.clone();
        }
        self.behind_interface.insert(key, Vec::new());
        let found = self.nested(|this| this.find_concrete(expr)).unwrap_or_default();
        self.behind_interface.insert(key, found.clone());
        found
    }

    fn find_concrete(&mut self, expr: ExprId) -> Vec<Known> {
        let ty = self.type_of(expr);
        if let Some(ty) = ty.filter(|ty| ty.dir.is_some() && ty.name.is_some() && !self.is_interface(ty)) {
            return vec![ty];
        }
        let program = self.program;
        let values = match self.expr(expr) {
            Expr::Local(variable) => program.vars[*variable].values.clone(),
            Expr::Element(of) => self.items(*of).to_vec(),
            Expr::Member { of, name } => {
                let owner = self.type_of(*of);
                self.field(owner.as_ref(), name, 0).map(|f| self.given[f].values.clone()).unwrap_or_default()
            }
            Expr::Result(of, _) | Expr::Call(Call { callee: of, .. }) => {
                let (call, index) = match self.expr(expr) {
                    Expr::Result(_, index) => (*of, *index),
                    _ => (expr, 0),
                };
                let Expr::Call(call) = self.expr(call) else { return Vec::new() };
                let Callees { funcs, certain } = self.callees(call.callee, call.args.len());
                if certain { self.returned(&funcs, index) } else { Vec::new() }
            }
            _ => Vec::new(),
        };
        values.into_iter().flat_map(|value| self.concrete(value)).collect()
    }

    fn items(&self, list: ExprId) -> &'p [ExprId] {
        let mut list = self.expr(list);
        if let Expr::Local(variable) = list
            && let [value] = self.program.vars[*variable].values[..]
        {
            list = self.expr(value);
        }
        if let Expr::List(items) = list { items } else { &[] }
    }

    fn method(&mut self, ty: &Known, name: &str, depth: usize) -> Vec<FuncId> {
        let (Some(dir), Some(of), true) = (&ty.dir, &ty.name, depth <= 4) else { return Vec::new() };
        let own = self.package_funcs(Some(dir), &format!("{of}.{name}"));
        if !own.is_empty() {
            return own;
        }
        for field in self.struct_fields(Some(ty)).iter().filter(|f| f.embedded) {
            let Some(inner) = field.ty.as_ref().map(|ty| self.resolve(ty)) else { continue };
            let promoted = self.method(&inner, name, depth + 1);
            if !promoted.is_empty() {
                return promoted;
            }
        }
        Vec::new()
    }

    // Types

    fn declared(&self, ty: &Known) -> Option<&'p source::Type> {
        self.packages.get(ty.dir.as_ref()?)?.types.get(ty.name.as_ref()?).copied()
    }

    fn is_interface(&self, ty: &Known) -> bool {
        matches!(self.declared(ty), Some(source::Type::Interface))
    }

    fn struct_fields(&self, ty: Option<&Known>) -> &'p [source::Field] {
        match ty.and_then(|ty| self.declared(ty)) {
            Some(source::Type::Struct(fields)) => fields,
            _ => &[],
        }
    }

    fn resolve(&mut self, ty: &TypeRef) -> Known {
        let dir = match &ty.pkg {
            Some(pkg) => self.package_dir(pkg, &ty.dir),
            None => Some(ty.dir.clone()),
        };
        Known { dir, name: Some(ty.name.clone()) }
    }

    /// The place of a struct's field in `given`.
    fn field(&mut self, ty: Option<&Known>, name: &Name, depth: usize) -> Option<usize> {
        let fields = self.struct_fields(ty);
        if depth > 4 {
            return None;
        }
        if let Some(own) = fields.iter().find(|f| f.name == *name) {
            let ty = ty?;
            let key = (ty.dir.clone()?, ty.name.clone()?, name.clone());
            let next = self.given.len();
            let place = *self.fields.entry(key).or_insert(next);
            if place == next {
                self.given.push(Given { ty: own.ty.clone(), values: Vec::new() });
            }
            return Some(place);
        }
        fields.iter().filter(|f| f.embedded).find_map(|f| {
            let inner = self.resolve(f.ty.as_ref()?);
            self.field(Some(&inner), name, depth + 1)
        })
    }

    fn type_of(&mut self, expr: ExprId) -> Option<Known> {
        let key = self.origin(expr);
        if let Some(known) = self.types.get(&key) {
            return known.clone();
        }
        // None for a variable assigned from itself: `log = log.With(…)`.
        self.types.insert(key, None);
        let found = self.nested(|this| this.find_type(expr)).flatten();
        self.types.insert(key, found.clone());
        found
    }

    fn find_type(&mut self, expr: ExprId) -> Option<Known> {
        let program = self.program;
        match self.expr(expr) {
            Expr::Local(variable) => {
                let variable = &program.vars[*variable];
                match &variable.ty {
                    Some(ty) => Some(self.resolve(ty)),
                    None => variable.values.iter().find_map(|value| self.type_of(*value)),
                }
            }
            Expr::Name { .. } | Expr::Imported { .. } => {
                let variable = self.package_variable(expr)?;
                match self.given[variable].ty.clone() {
                    Some(ty) => Some(self.resolve(&ty)),
                    None => self.given[variable].values.clone().into_iter().find_map(|value| self.type_of(value)),
                }
            }
            Expr::Member { of, name } => {
                let owner = self.type_of(*of);
                let field = self.field(owner.as_ref(), name, 0)?;
                let ty = self.given[field].ty.clone()?;
                Some(self.resolve(&ty))
            }
            Expr::Struct { ty, .. } => Some(self.resolve(ty)),
            Expr::Result(of, index) => match self.expr(*of) {
                Expr::Call(call) => self.result_type(call, *index),
                _ => None,
            },
            Expr::Call(call) => self.result_type(call, 0),
            _ => None,
        }
    }

    fn result_type(&mut self, call: &'p Call, index: usize) -> Option<Known> {
        let Callees { funcs, certain } = self.callees(call.callee, call.args.len());
        if let Some(func) = funcs.first() {
            let result = self.func(*func).results.get(index)?.as_ref().filter(|_| certain)?;
            return Some(self.resolve(result));
        }
        // A constructor in a file that names no route: `users.NewHandler(db)`.
        let (dir, name) = match self.expr(call.callee) {
            Expr::Name { dir, name } => (Some(dir.clone()), name),
            Expr::Imported { dir, pkg, name } => (self.package_dir(pkg, dir), name),
            _ => return None,
        };
        let name = name.strip_prefix("New").filter(|_| index == 0)?;
        let types = dir.as_ref().and_then(|dir| self.packages.get(dir)).map(|p| &p.types);
        let name = types.and_then(|types| types.get_key_value(name)).map(|(name, _)| name.clone());
        Some(Known { dir, name })
    }

    fn package_variable(&mut self, expr: ExprId) -> Option<usize> {
        let (dir, name) = match self.expr(expr) {
            Expr::Name { dir, name } => (dir.clone(), name),
            Expr::Imported { dir, pkg, name } => (self.package_dir(pkg, dir)?, name),
            _ => return None,
        };
        self.variables.get(&(dir, name.clone())).copied()
    }

    fn package_dir(&mut self, pkg: &Name, from: &Name) -> Option<Name> {
        let key = (from.clone(), pkg.clone());
        if let Some(known) = self.package_dirs.get(&key) {
            return known.clone();
        }
        let found = self.find_package(pkg, from);
        self.package_dirs.insert(key, found.clone());
        found
    }

    /// The folder an import path names: by the modules of the project's `go.mod` files, or without one above the
    /// importing file, the folder sharing the most trailing names with the path.
    fn find_package(&self, pkg: &str, from: &str) -> Option<Name> {
        let common = |a: &mut dyn Iterator<Item = &str>, b: &mut dyn Iterator<Item = &str>| {
            a.zip(b).take_while(|(a, b)| a == b).count()
        };
        let under = |path: &str, folder: &str| {
            path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        if self.modules.iter().any(|(dir, _)| under(from, dir)) {
            let owners = self.modules.iter().rev().filter(|(_, path)| under(pkg, path));
            let near = |dir: &str| common(&mut dir.split('/'), &mut from.split('/'));
            let (dir, path) = owners.max_by_key(|(dir, path)| (path.len(), near(dir)))?;
            return Some(format!("{dir}{}", &pkg[path.len()..]).into());
        }
        if pkg == "net/http" {
            return None;
        }
        let (mut best, mut most) = (None, 0);
        for dir in &self.folders {
            let shared = common(&mut pkg.rsplit('/'), &mut dir.rsplit('/'));
            if shared > most {
                (best, most) = (Some(dir.clone()), shared);
            } else if shared == most {
                best = None;
            }
        }
        best
    }

    // Routers

    fn routers(&mut self, expr: ExprId, frame: &Look) -> Vec<Router> {
        if self.depth > MAX_DEPTH {
            return Vec::new();
        }
        self.depth += 1;
        let routers = self.evaluate(expr, frame);
        self.depth -= 1;
        // The ways through a function's branches often lead to one router.
        let mut distinct: Vec<Router> = Vec::with_capacity(routers.len());
        for router in routers {
            let same =
                |other: &Router| Router { owner: None, ..other.clone() } == Router { owner: None, ..router.clone() };
            if distinct.len() < MAX_ROUTERS && !distinct.iter().any(same) {
                distinct.push(router);
            }
        }
        distinct
    }

    fn all_routers(&mut self, values: &[ExprId], frame: &Look) -> Vec<Router> {
        values.iter().flat_map(|value| self.routers(*value, frame)).collect()
    }

    /// `evaluate` once for `key`; a value that depends on itself has no router.
    fn once(&mut self, key: Origin, frame: &Look, evaluate: impl FnOnce(&mut Self) -> Vec<Router>) -> Vec<Router> {
        let known = match frame {
            Some(frame) => frame.evaluated.borrow().get(&key).cloned(),
            None => self.evaluated.get(&key).cloned(),
        };
        if let Some(known) = known {
            return known;
        }
        self.remember(key, frame, Vec::new());
        let routers = evaluate(self);
        self.remember(key, frame, routers.clone());
        routers
    }

    fn remember(&mut self, key: Origin, frame: &Look, routers: Vec<Router>) {
        match frame {
            Some(frame) => frame.evaluated.borrow_mut().insert(key, routers),
            None => self.evaluated.insert(key, routers),
        };
    }

    fn evaluate(&mut self, expr: ExprId, frame: &Look) -> Vec<Router> {
        let program = self.program;
        match self.expr(expr) {
            Expr::Local(id) => {
                let variable = &program.vars[*id];
                let key = Origin::Variable(*id);
                if let Some((arg, outer)) = self.argument(expr, frame) {
                    return arg.map(|arg| self.routers(arg, &outer)).unwrap_or_default();
                }
                if let Some((func, index)) = variable.param {
                    return self.once(key, &None, |this| this.parameter(func, index, variable.ty.as_ref(), key));
                }
                self.once(key, frame, |this| match variable.values.as_slice() {
                    [] => zero_value(variable.ty.as_ref(), key),
                    values => this.all_routers(values, frame),
                })
            }
            Expr::Name { .. } | Expr::Imported { .. } => {
                if self.is_net_http(expr, "DefaultServeMux") {
                    return vec![Router::new(Framework::NetHttp, None)];
                }
                self.package_variable(expr).map(|v| self.given_routers(v, false)).unwrap_or_default()
            }
            Expr::Member { of, name } => {
                let own = self.routers(*of, frame);
                if !own.is_empty() {
                    // A Gin engine embeds its root group.
                    return if &**name == "RouterGroup" { own } else { Vec::new() };
                }
                let owner = self.type_of(*of);
                self.field_routers(owner.as_ref(), name)
            }
            Expr::Struct { ty, .. } => {
                let ty = TypeRef { pointer: false, ..ty.clone() };
                zero_value(Some(&ty), Origin::Expr(expr))
            }
            Expr::Result(of, index) => match self.expr(*of) {
                Expr::Call(call) => self.call_routers(*of, call, *index, frame),
                _ => Vec::new(),
            },
            Expr::Call(call) => self.once(Origin::Expr(expr), frame, |this| this.call_routers(expr, call, 0, frame)),
            _ => Vec::new(),
        }
    }

    /// The routers method `name` is called on: the expression's, or those its struct embeds unless it has a method
    /// of its own.
    fn receiver(&mut self, expr: ExprId, name: &str, frame: &Look) -> Vec<Router> {
        let own = self.routers(expr, frame);
        if own.is_empty() { self.embedded(expr, name) } else { own }
    }

    fn embedded(&mut self, expr: ExprId, name: &str) -> Vec<Router> {
        let Some(ty) = self.type_of(expr) else { return Vec::new() };
        if !self.method(&ty, name, 0).is_empty() {
            return Vec::new();
        }
        let fields = self.struct_fields(Some(&ty)).iter();
        let fields = fields.filter(|f| f.embedded && framework_of(f.ty.as_ref()).is_some());
        fields.flat_map(|f| self.field_routers(Some(&ty), &f.name)).collect()
    }

    fn field_routers(&mut self, owner: Option<&Known>, name: &Name) -> Vec<Router> {
        self.field(owner, name, 0).map(|field| self.given_routers(field, true)).unwrap_or_default()
    }

    fn given_routers(&mut self, given: usize, field: bool) -> Vec<Router> {
        let key = Origin::Given(given);
        self.once(key, &None, |this| {
            let values = this.given[given].values.clone();
            let ty = this.given[given].ty.clone();
            let (own, others): (Vec<ExprId>, Vec<ExprId>) =
                values.iter().partition(|value| this.depends_on(**value, given, &mut HashSet::new()));
            let mut routers = this.all_routers(&others, &None);
            for value in own {
                this.evaluated.insert(key, routers.clone());
                let next = this.routers(value, &None);
                if !next.is_empty() {
                    routers = next;
                }
            }
            if !routers.is_empty() {
                routers
            } else if field {
                this.unassigned(ty.as_ref(), !values.is_empty(), key)
            } else if values.is_empty() {
                zero_value(ty.as_ref(), key)
            } else {
                Vec::new()
            }
        })
    }

    /// Whether an expression is made from the field or package variable it is given to.
    fn depends_on(&mut self, expr: ExprId, given: usize, seen: &mut HashSet<Origin>) -> bool {
        if !seen.insert(self.origin(expr)) {
            return false;
        }
        let program = self.program;
        let within: Vec<ExprId> = match self.expr(expr) {
            Expr::Local(variable) => program.vars[*variable].values.clone(),
            Expr::Name { .. } | Expr::Imported { .. } => return self.package_variable(expr) == Some(given),
            Expr::Member { of, name } => {
                let owner = self.type_of(*of);
                if self.field(owner.as_ref(), name, 0) == Some(given) {
                    return true;
                }
                vec![*of]
            }
            Expr::Result(of, _) => vec![*of],
            Expr::Call(call) => std::iter::once(call.callee).chain(call.args.iter().copied()).collect(),
            _ => return false,
        };
        let any = |this: &mut Self| within.into_iter().any(|each| this.depends_on(each, given, seen));
        self.nested(any).unwrap_or_default()
    }

    fn parameter(&mut self, func: FuncId, index: usize, ty: Option<&TypeRef>, key: Origin) -> Vec<Router> {
        let callers = self.callers.get(&func).cloned().unwrap_or_default();
        let mut routers = Vec::new();
        for caller in &callers {
            match caller {
                Caller::Call(call) => {
                    let arg = self.call(*call).args.get(index);
                    routers.extend(arg.map(|arg| self.routers(*arg, &None)).unwrap_or_default());
                }
                Caller::Group(call) => {
                    let Call { callee, args, .. } = self.call(*call);
                    let Expr::Member { of, name } = self.expr(*callee) else { continue };
                    if index > 0 {
                        continue;
                    }
                    for router in self.receiver(*of, name, &None) {
                        if router.framework == Framework::Chi {
                            let nested = &**name == "Route";
                            let path = nested.then(|| self.text(args.first().copied(), &None));
                            routers.push(path.map_or(router.clone(), |path| router.within(path)));
                        }
                    }
                }
            }
        }
        if !routers.is_empty() {
            return routers;
        }
        let given = !callers.is_empty() || self.maybe_called.contains(&func) || self.func(func).literal;
        self.unassigned(ty, given, key)
    }

    /// The router of a parameter or field no value was found for. A Gin engine starts at the root wherever it comes
    /// from. Others may have a prefix before them: they are taken to have none only when nothing in the project
    /// gives them a value, and a Gin group never is.
    fn unassigned(&self, ty: Option<&TypeRef>, given: bool, base: Origin) -> Vec<Router> {
        let Some((framework, ty)) = framework_of(ty).zip(ty) else { return Vec::new() };
        let root = if framework == Framework::NetHttp { !self.strips } else { &*ty.name == "Engine" };
        if &*ty.name == "RouterGroup" || (given && !root) {
            return Vec::new();
        }
        vec![Router::new(framework, Some(base))]
    }

    fn call_routers(&mut self, id: ExprId, call: &'p Call, index: usize, frame: &Look) -> Vec<Router> {
        let Call { callee, args, within: owner, .. } = call;
        if let Expr::Imported { pkg, name, .. } = self.expr(*callee)
            && let Some(framework) = constructed(pkg, name)
        {
            return vec![Router { owner: *owner, ..Router::new(framework, Some(Origin::Expr(id))) }];
        }
        let member = match self.expr(*callee) {
            Expr::Member { of, name } if index == 0 => Some((*of, name)),
            _ => None,
        };
        if let Some((of, name)) = member {
            let own = self.routers(of, frame);
            if !own.is_empty() {
                return own.into_iter().filter_map(|router| self.derived(router, name, args, frame)).collect();
            }
        }
        let Callees { funcs, certain } = self.callees(*callee, args.len());
        if funcs.is_empty() {
            let Some((of, name)) = member else { return Vec::new() };
            let embedded = self.embedded(of, name);
            return embedded.into_iter().filter_map(|router| self.derived(router, name, args, frame)).collect();
        }
        let mut out = Vec::new();
        for func in funcs.into_iter().filter(|_| certain) {
            // By its declared type, so that calls that have nothing to do with routers are not looked into.
            let inner = if returns_router(self.func(func), index) { enter(func, args, frame) } else { None };
            if inner.is_none() {
                continue;
            }
            for router in self.all_routers(&self.returned(&[func], index), &inner) {
                out.push(match router.base {
                    Some(base) if router.owner == Some(func) => {
                        Router { base: Some(self.made_by(id, base)), owner: *owner, ..router }
                    }
                    _ => router,
                });
            }
        }
        out
    }

    /// The router a call gets from a function that makes a new one, `base`, each time.
    fn made_by(&mut self, call: ExprId, base: Origin) -> Origin {
        let next = self.made.len();
        let made = *self.made.entry((call, base)).or_insert(next);
        if made == next {
            let own = Some(Origin::Made(made));
            self.mount(base, Mount { base: own, stripped: Some(String::new()), chi: None, same: true });
        }
        Origin::Made(made)
    }

    /// What `router.name(args)` returns, when that is a router.
    fn derived(&mut self, router: Router, name: &str, args: &[ExprId], frame: &Look) -> Option<Router> {
        let same = match router.framework {
            Framework::NetHttp => false,
            Framework::Gin => {
                VERBS.contains(&name)
                    || matches!(name, "Any" | "Handle" | "Match" | "Use" | "With")
                    || name.starts_with("Static")
            }
            Framework::Chi => matches!(name, "With" | "Group"),
            Framework::Gorilla => !router.route && matches!(name, "StrictSlash" | "SkipClean" | "UseEncodedPath"),
        };
        if same {
            return Some(router);
        }
        let mut path = || self.text(args.first().copied(), frame);
        match (router.framework, name) {
            (Framework::Gin, "Group") | (Framework::Chi, "Route") => Some(router.within(path())),
            (Framework::Gorilla, "PathPrefix" | "Path") => Some(Router { route: true, ..router.within(path()) }),
            (Framework::Gorilla, "Methods") => {
                let methods = args.iter().map(|arg| self.text(Some(*arg), frame)).collect();
                Some(Router { route: true, methods: Some(methods), ..router })
            }
            (Framework::Gorilla, "Subrouter") => router.route.then_some(Router { route: false, ..router }),
            (
                Framework::Gorilla,
                "NewRoute" | "Name" | "Host" | "Headers" | "HeadersRegexp" | "Queries" | "Schemes" | "MatcherFunc",
            ) => Some(Router { route: true, ..router }),
            _ => None,
        }
    }

    // Mounts

    /// `r.Mount("/admin", adminRouter())`, `mux.Handle("/api/", http.StripPrefix("/api", api))`.
    fn link_mount(&mut self, id: ExprId) {
        let Some(handler) = self.handler_of(id) else { return };
        let Call { callee, args, .. } = self.call(id);
        let mounts = matches!(self.expr(*callee), Expr::Member { name, .. } if &**name == "Mount");
        let parents = self.registrars(id, &None);
        if parents.is_empty() && !mounts {
            return;
        }
        let path = self.text(args.first().copied(), &None);
        for Served { router, stripped } in self.served(handler, &None, Some(String::new())) {
            let Some(base) = router.base else { continue };
            // Mounted by a router nothing is known about.
            if parents.is_empty() && router.framework == Framework::Chi {
                self.mount(base, Mount { base: None, stripped: None, chi: None, same: false });
            }
            for parent in parents.iter().filter(|parent| parent.base != Some(base)) {
                let pattern = path.as_ref().filter(|_| stripped.is_some()).map(|p| {
                    let p = p.strip_suffix('*').unwrap_or(p);
                    p.strip_suffix('/').unwrap_or(p).to_owned()
                });
                let chi = (mounts && parent.framework == Framework::Chi).then(|| (parent.clone(), pattern));
                self.mount(base, Mount { base: parent.base, stripped: stripped.clone(), chi, same: false });
            }
        }
    }

    /// The routers behind a handler, through the middleware around them and the functions that hand requests on;
    /// `stripped` is none for one that is behind some handler, but maybe not this one.
    fn served(&mut self, handler: ExprId, frame: &Look, stripped: Option<String>) -> Vec<Served> {
        let key = (stripped.clone(), self.origin(handler));
        let known = match frame {
            Some(frame) => frame.served.borrow().get(&key).cloned(),
            None => self.behind.get(&key).cloned(),
        };
        if let Some(known) = known {
            return known;
        }
        let store = |this: &mut Self, served| match frame {
            Some(frame) => frame.served.borrow_mut().insert(key.clone(), served),
            None => this.behind.insert(key.clone(), served),
        };
        store(self, Vec::new());
        let found = self.nested(|this| this.find_served(handler, frame, stripped)).unwrap_or_default();
        let mut served: Vec<Served> = Vec::new();
        for each in found {
            let same = |s: &&mut Served| s.stripped == each.stripped && s.router.base == each.router.base;
            match served.iter_mut().find(same) {
                Some(same) => *same = each,
                None => served.push(each),
            }
        }
        store(self, served.clone());
        served
    }

    fn all_served(&mut self, values: &[ExprId], frame: &Look, stripped: &Option<String>) -> Vec<Served> {
        values.iter().flat_map(|value| self.served(*value, frame, stripped.clone())).collect()
    }

    fn find_served(&mut self, handler: ExprId, frame: &Look, stripped: Option<String>) -> Vec<Served> {
        if let Expr::Member { of, name } = self.expr(handler)
            && &**name == "ServeHTTP"
        {
            return self.served(*of, frame, stripped);
        }
        if let Some((arg, outer)) = self.argument(handler, frame) {
            return arg.map(|arg| self.served(arg, &outer, stripped)).unwrap_or_default();
        }
        let routers = self.receiver(handler, "ServeHTTP", frame);
        if !routers.is_empty() {
            return routers.into_iter().map(|router| Served { router, stripped: stripped.clone() }).collect();
        }
        let ty = self.type_of(handler);
        let mut hands = ty.map(|ty| self.method(&ty, "ServeHTTP", 0)).unwrap_or_default();
        if !matches!(self.expr(handler), Expr::Call(_) | Expr::Local(_)) {
            let Callees { funcs, certain } = self.callees(handler, 2);
            hands.extend(funcs.into_iter().filter(|_| certain));
        }
        if let Some(func) = hands.into_iter().find(|func| self.dispatchers.contains(func)) {
            return vec![Served { router: Router::new(Framework::NetHttp, Some(Origin::Func(func))), stripped }];
        }
        let program = self.program;
        match self.expr(handler) {
            Expr::Local(variable) => self.all_served(&program.vars[*variable].values, frame, &stripped),
            Expr::Member { of, name } => {
                let owner = self.type_of(*of);
                let field = self.field(owner.as_ref(), name, 0);
                let mut values = field.map(|f| self.given[f].values.clone()).unwrap_or_default();
                values.retain(|value| !self.is_parameter(*value));
                self.all_served(&values, &None, &stripped)
            }
            Expr::Call(Call { callee, args, .. }) => {
                if let (true, Some(inner)) = (self.is_net_http(*callee, "StripPrefix"), args.get(1)) {
                    let prefix = self.text(args.first().copied(), frame);
                    return self.served(*inner, frame, stripped.zip(prefix).map(|(before, p)| before + &p));
                }
                let Callees { funcs, certain } = self.callees(*callee, args.len());
                if funcs.is_empty() {
                    return self.all_served(args, frame, &stripped);
                }
                let mut out = Vec::new();
                for id in funcs {
                    let func = self.func(id);
                    let inner = if returns_router(func, 0) { enter(id, args, frame) } else { None };
                    if inner.is_none() {
                        continue;
                    }
                    let cut = stripped.clone().filter(|_| certain);
                    let returned = self.all_served(&self.returned(&[id], 0), &inner, &cut);
                    if !returned.is_empty() {
                        out.extend(returned);
                        continue;
                    }
                    // A middleware takes a handler; anything else makes one of its own from its arguments.
                    let takes = |i: usize| func.params.get(i).is_some_and(|p| is_handler(program.vars[*p].ty.as_ref()));
                    let taken: Vec<ExprId> =
                        args.iter().enumerate().filter(|(i, _)| takes(*i)).map(|(_, a)| *a).collect();
                    out.extend(self.all_served(&taken, frame, &stripped));
                }
                out
            }
            _ => Vec::new(),
        }
    }

    /// Whether a value comes from outside the function: a middleware's `next` is another router in each call.
    fn is_parameter(&mut self, expr: ExprId) -> bool {
        let key = self.origin(expr);
        if let Some(known) = self.outside.get(&key) {
            return *known;
        }
        self.outside.insert(key, false);
        let program = self.program;
        let within: Vec<ExprId> = match self.expr(expr) {
            Expr::Local(variable) => {
                let variable = &program.vars[*variable];
                if variable.param.is_some() {
                    self.outside.insert(key, true);
                    return true;
                }
                variable.values.clone()
            }
            Expr::Member { of, .. } => vec![*of],
            Expr::Concat(left, right) => vec![*left, *right],
            Expr::Call(call) => call.args.iter().copied().chain([call.callee]).collect(),
            _ => Vec::new(),
        };
        let any = |this: &mut Self| within.into_iter().any(|each| this.is_parameter(each));
        let found = self.nested(any).unwrap_or_default();
        self.outside.insert(key, found);
        found
    }

    /// What the paths of a router begin with, for each place that serves it.
    fn prefixes(&mut self, router: &Router) -> Vec<Option<String>> {
        let before = self.prefixes_of(router.base, router.framework == Framework::Chi);
        before.into_iter().map(|before| joined(before, router.prefix.as_deref())).collect()
    }

    /// The same for a base; without `chi`, only what is no longer in the URL the router sees.
    fn prefixes_of(&mut self, base: Option<Origin>, chi: bool) -> Vec<Option<String>> {
        let mounts = base.and_then(|base| self.mounts.get(&base)).cloned();
        let Some((base, mounts)) = base.zip(mounts) else { return vec![Some(String::new())] };
        if let Some(known) = self.served_under.get(&(chi, base)) {
            return known.clone();
        }
        self.served_under.insert((chi, base), Vec::new());
        let mut unique: Vec<Option<String>> = Vec::new();
        for mount in mounts {
            let found = if mount.same {
                self.prefixes_of(mount.base, chi)
            } else if let (true, Some((parent, pattern))) = (chi, &mount.chi) {
                let before = self.prefixes(parent);
                before.into_iter().map(|before| joined(before, pattern.as_deref())).collect()
            } else {
                // Chi finds the rest of the path through a handler of the project's own too.
                let hands = matches!(mount.base, Some(Origin::Func(f)) if self.dispatchers.contains(&f));
                let through = chi && hands && mount.stripped.as_deref() == Some("");
                let before = self.prefixes_of(mount.base, through);
                before.into_iter().map(|before| joined(before, mount.stripped.as_deref())).collect()
            };
            for prefix in found {
                if unique.len() < MAX_ROUTERS && !unique.contains(&prefix) {
                    unique.push(prefix);
                }
            }
        }
        self.served_under.insert((chi, base), unique.clone());
        unique
    }

    // Registrations

    /// The routers a call is made on; `http.HandleFunc` registers on the default ServeMux.
    fn registrars(&mut self, id: ExprId, frame: &Look) -> Vec<Router> {
        let callee = self.call(id).callee;
        if let Expr::Member { of, name } = self.expr(callee) {
            return self.receiver(*of, name, frame);
        }
        let default = self.is_net_http(callee, "Handle") || self.is_net_http(callee, "HandleFunc");
        if default { vec![Router::new(Framework::NetHttp, None)] } else { Vec::new() }
    }

    /// The argument that serves the requests, for a call that may register one.
    fn handler_of(&self, id: ExprId) -> Option<ExprId> {
        let Call { callee, args, .. } = self.call(id);
        let (Expr::Member { name, .. } | Expr::Imported { name, .. }) = self.expr(*callee) else { return None };
        // Gorilla's `Handler(h)` ends a route whose path was given before.
        let enough = args.len() > 1 || matches!(&**name, "Handler" | "HandlerFunc");
        args.last().copied().filter(|_| enough)
    }

    /// The routes a call declares, and whether some have a path or prefix it doesn't tell.
    fn registered(&mut self, id: ExprId, frame: &Look) -> (Vec<Registered>, bool) {
        let Some(handler) = self.handler_of(id) else { return (Vec::new(), false) };
        let (mut found, mut unknown) = (Vec::new(), false);
        for router in self.registrars(id, frame) {
            let Some((methods, path)) = self.registration(&router, id, frame) else { continue };
            unknown |= path.is_none() || router.prefix.is_none() || methods.contains(&None);
            let Some(path) = path else { continue };
            let framework = router.framework;
            for prefix in self.prefixes(&router).into_iter().flatten() {
                let url = normalized(framework, &join_path(framework, &prefix, &path));
                let each = methods.iter().flatten();
                found.extend(each.map(|method| Registered { framework, method: method.clone(), url: url.clone() }));
            }
        }
        // A router in the handler's place has its own routes.
        if !found.is_empty() {
            let served = self.served(handler, frame, Some(String::new()));
            if served.iter().any(|s| s.router.base.is_none_or(|base| !self.loops.contains(&base))) {
                return (Vec::new(), false);
            }
        }
        (found, unknown)
    }

    /// The methods and the path a call on a router gives, each none when only known at run time.
    #[allow(clippy::type_complexity)]
    fn registration(
        &mut self,
        router: &Router,
        id: ExprId,
        frame: &Look,
    ) -> Option<(Vec<Option<String>>, Option<String>)> {
        let Call { callee, args, next, .. } = self.call(id);
        let (Expr::Member { name, .. } | Expr::Imported { name, .. }) = self.expr(*callee) else { return None };
        let name = &**name;
        let first = args.first().copied();
        let path = self.text(first, frame);
        let mut second = || self.text(args.get(1).copied(), frame);
        let handles = matches!(name, "Handle" | "HandleFunc");
        match router.framework {
            Framework::Gin if VERBS.contains(&name) => Some((vec![Some(name.to_owned())], path)),
            Framework::Gin => match name {
                "Any" => Some((vec![Some("ANY".to_owned())], path)),
                "Handle" => Some((vec![path], second())),
                "Match" => {
                    let second = second();
                    let items = first.map(|list| self.items(list)).unwrap_or_default();
                    Some((items.iter().map(|item| self.text(Some(*item), frame)).collect(), second))
                }
                _ => None,
            },
            Framework::Chi if CHI_VERBS.contains(&name) => Some((vec![Some(name.to_uppercase())], path)),
            Framework::Chi if matches!(name, "Method" | "MethodFunc") => {
                Some((vec![path.map(|method| method.to_uppercase())], second()))
            }
            Framework::Gorilla => {
                let direct = handles && !router.route;
                let built = router.route && matches!(name, "Handler" | "HandlerFunc") && self.has_path(id);
                if !direct && !built {
                    return None;
                }
                let mut methods = router.methods.clone().unwrap_or(vec![Some("ANY".to_owned())]);
                let mut after = *next;
                while let Some(call) = after.map(|after| self.call(after)) {
                    if matches!(self.expr(call.callee), Expr::Member { name, .. } if &**name == "Methods") {
                        methods = call.args.iter().map(|arg| self.text(Some(*arg), frame)).collect();
                    }
                    after = call.next;
                }
                let methods = methods.into_iter().map(|m| m.map(|m| m.to_uppercase())).collect();
                Some((methods, if direct { path } else { Some(String::new()) }))
            }
            Framework::NetHttp | Framework::Chi => handles.then(|| match path.as_deref().and_then(pattern) {
                Some((method, path)) => (vec![Some(method)], Some(path)),
                None => (vec![Some("ANY".to_owned())], None),
            }),
        }
    }

    /// Whether `Path("/x")` came before: `r.PathPrefix("/static/").Handler(files)` serves a tree, not a route.
    fn has_path(&self, id: ExprId) -> bool {
        let mut callee = self.call(id).callee;
        while let Expr::Member { of, .. } = self.expr(callee)
            && let Expr::Call(before) = self.expr(*of)
        {
            callee = before.callee;
            if matches!(self.expr(callee), Expr::Member { name, .. } if &**name == "Path") {
                return true;
            }
        }
        false
    }

    /// The handler's package, with its type for a method (`users.Handler`), and its name; empty for an inline one.
    fn handler_name(&mut self, handler: Option<ExprId>, file: usize) -> (String, String) {
        let own = self.program.files[file].package.to_string();
        match handler.map(|handler| self.expr(handler)) {
            Some(Expr::Name { name, .. }) => (own, name.to_string()),
            Some(Expr::Imported { dir, pkg, name }) => {
                let package = self.package_dir(pkg, dir).and_then(|dir| self.packages.get(&dir));
                let package = package.map_or(pkg.rsplit('/').next().unwrap_or(pkg), |p| &p.name);
                (package.to_owned(), name.to_string())
            }
            Some(Expr::Member { of, name }) => {
                let ty = self.type_of(*of);
                let package = ty.as_ref().and_then(|ty| self.packages.get(ty.dir.as_ref()?)).map(|p| &p.name);
                let class = package.zip(ty.as_ref().and_then(|ty| ty.name.as_ref()));
                (class.map_or(own, |(package, ty)| format!("{package}.{ty}")), name.to_string())
            }
            // `s.handleUsers()` returns the handler; middleware and `http.HandlerFunc` take it.
            Some(Expr::Call(call)) => {
                let inner = call.args.last().copied().filter(|arg| self.may_handle(*arg));
                self.handler_name(Some(inner.unwrap_or(call.callee)), file)
            }
            _ => (own, String::new()),
        }
    }

    /// Whether an argument is the handler a middleware wraps, and not a value a handler is made from.
    fn may_handle(&mut self, expr: ExprId) -> bool {
        match self.expr(expr) {
            Expr::Member { of, name } => {
                let owner = self.type_of(*of);
                self.field(owner.as_ref(), name, 0).is_none()
            }
            Expr::Name { .. } | Expr::Imported { .. } => self.package_variable(expr).is_none(),
            Expr::Call(_) | Expr::Func(_) => true,
            _ => false,
        }
    }

    /// A string known without running the program.
    fn text(&mut self, expr: Option<ExprId>, frame: &Look) -> Option<String> {
        self.text_within(expr?, frame, 0)
    }

    fn text_within(&mut self, expr: ExprId, frame: &Look, depth: usize) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        let constant = |this: &Self, dir: &Name, name: &Name| this.packages.get(dir)?.consts.get(name).copied();
        match self.expr(expr) {
            Expr::Text(text) => Some(text.clone()),
            Expr::Concat(left, right) => {
                let left = self.text_within(*left, frame, depth + 1)?;
                Some(left + &self.text_within(*right, frame, depth + 1)?)
            }
            Expr::Local(variable) => {
                if let Some((arg, outer)) = self.argument(expr, frame) {
                    return self.text_within(arg?, &outer, depth + 1);
                }
                match self.program.vars[*variable].values[..] {
                    [value] => self.text_within(value, frame, depth + 1),
                    _ => None,
                }
            }
            Expr::Name { dir, name } => self.text_within(constant(self, dir, name)?, &None, depth + 1),
            Expr::Imported { dir, pkg, name } => {
                if &**pkg == "net/http" {
                    return name.strip_prefix("Method").filter(|m| !m.is_empty()).map(str::to_uppercase);
                }
                let dir = self.package_dir(pkg, dir)?;
                self.text_within(constant(self, &dir, name)?, &None, depth + 1)
            }
            _ => None,
        }
    }

    /// What a parameter stands for in the call being looked into, and where that is to be read.
    fn argument(&self, expr: ExprId, frame: &Look) -> Option<(Option<ExprId>, Look)> {
        let Expr::Local(variable) = self.expr(expr) else { return None };
        let (func, index) = self.program.vars[*variable].param?;
        let mut at = frame.as_ref();
        while let Some(frame) = at {
            if frame.func == func {
                return Some((frame.args.get(index).copied(), frame.outer.clone()));
            }
            at = frame.outer.as_ref();
        }
        None
    }
}

/// A look into a call of `func`; none when it is already being looked into.
fn enter(func: FuncId, args: &[ExprId], outer: &Look) -> Look {
    let mut at = outer.as_ref();
    while let Some(frame) = at {
        if frame.func == func {
            return None;
        }
        at = frame.outer.as_ref();
    }
    let (evaluated, served) = (RefCell::default(), RefCell::default());
    Some(Rc::new(Frame { func, args: args.to_vec(), outer: outer.clone(), evaluated, served }))
}

fn returns_router(func: &Func, index: usize) -> bool {
    let result = func.results.get(index).and_then(Option::as_ref);
    framework_of(result).is_some() || is_handler(result)
}

fn is_handler(ty: Option<&TypeRef>) -> bool {
    ty.is_some_and(|ty| ty.pkg.as_deref() == Some("net/http") && matches!(&*ty.name, "Handler" | "HandlerFunc"))
}

fn framework_of_package(pkg: &str) -> Option<Framework> {
    match pkg {
        "net/http" => Some(Framework::NetHttp),
        "github.com/gin-gonic/gin" => Some(Framework::Gin),
        "github.com/gorilla/mux" => Some(Framework::Gorilla),
        _ => {
            let version = pkg.strip_prefix("github.com/go-chi/chi")?;
            let known = version.is_empty() || version.strip_prefix("/v").is_some_and(|v| v.parse::<u32>().is_ok());
            known.then_some(Framework::Chi)
        }
    }
}

fn framework_of(ty: Option<&TypeRef>) -> Option<Framework> {
    let ty = ty?;
    let framework = framework_of_package(ty.pkg.as_ref()?)?;
    let names: &[&str] = match framework {
        Framework::NetHttp => &["ServeMux"],
        Framework::Gin => &["Engine", "RouterGroup", "IRouter", "IRoutes"],
        Framework::Chi => &["Router", "Mux"],
        Framework::Gorilla => &["Router"],
    };
    names.contains(&&*ty.name).then_some(framework)
}

fn constructed(pkg: &str, name: &str) -> Option<Framework> {
    let framework = framework_of_package(pkg)?;
    let names: &[&str] = match framework {
        Framework::NetHttp => &["NewServeMux"],
        Framework::Gin => &["New", "Default"],
        Framework::Chi => &["NewRouter", "NewMux"],
        Framework::Gorilla => &["NewRouter"],
    };
    names.contains(&name).then_some(framework)
}

/// `var mux http.ServeMux` is ready to use; a nil pointer or interface is not a router.
fn zero_value(ty: Option<&TypeRef>, base: Origin) -> Vec<Router> {
    let ty = ty.filter(|ty| !ty.pointer && matches!(&*ty.name, "ServeMux" | "Router"));
    let framework = framework_of(ty).filter(|f| *f != Framework::Chi);
    framework.map(|framework| Router::new(framework, Some(base))).into_iter().collect()
}

fn joined(before: Option<String>, prefix: Option<&str>) -> Option<String> {
    before.zip(prefix).map(|(before, prefix)| format!("{}{prefix}", before.strip_suffix('/').unwrap_or(&before)))
}

/// `[METHOD ][HOST]/path` of a `ServeMux`; Chi's `Handle` takes a method too.
fn pattern(text: &str) -> Option<(String, String)> {
    let (method, rest) = match text.split_once([' ', '\t']) {
        Some((method, rest)) if !method.is_empty() && method.bytes().all(|b| b.is_ascii_uppercase()) => {
            (method, rest.trim_start_matches([' ', '\t']))
        }
        _ => ("ANY", text),
    };
    let path = rest.find('/').filter(|at| !rest[..*at].contains(char::is_whitespace))?;
    Some((method.to_owned(), rest[path..].to_owned()))
}

/// Joins as the framework does: they differ in what becomes of the slash between and at the end.
fn join_path(framework: Framework, prefix: &str, path: &str) -> String {
    let open = prefix.strip_suffix('/').unwrap_or(prefix);
    match framework {
        Framework::Chi if path == "/" && !prefix.is_empty() => prefix.to_owned(),
        Framework::Gin if path.is_empty() => prefix.to_owned(),
        Framework::Gin => {
            let mut out = String::new();
            for c in prefix.chars().chain(['/']).chain(path.chars()) {
                if c != '/' || !out.ends_with('/') {
                    out.push(c);
                }
            }
            out
        }
        _ => format!("{open}{path}"),
    }
}

/// Path parameters as `{name}`; an unnamed wildcard stays `*`.
fn normalized(framework: Framework, url: &str) -> String {
    let mut out = String::new();
    let mut rest = url;
    while let Some(c) = rest.chars().next() {
        if framework == Framework::Gin {
            let name = rest[1.min(rest.len())..].split('/').next().unwrap_or_default();
            if rest.starts_with("\\:") {
                out.push(':');
                rest = &rest[2..];
                continue;
            }
            if matches!(c, ':' | '*') && !name.is_empty() {
                out.push_str(&format!("{{{name}}}"));
                rest = &rest[1 + name.len()..];
                continue;
            }
        } else if c == '{' {
            // The regular expression may have braces: `{id:[0-9]{3}}`.
            let mut depth = 0;
            let end = rest.char_indices().find(|(_, c)| {
                depth += i32::from(*c == '{') - i32::from(*c == '}');
                depth == 0
            });
            if let Some((end, _)) = end {
                let name = rest[1..end].split(':').next().unwrap_or_default();
                let name = name.strip_suffix("...").unwrap_or(name).trim();
                if name != "$" {
                    out.push_str(&format!("{{{name}}}"));
                }
                rest = &rest[end + 1..];
                continue;
            }
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    if out.is_empty() { "/".to_owned() } else { out }
}

#[cfg(test)]
mod tests;
