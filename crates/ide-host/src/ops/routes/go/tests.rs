use super::*;
use std::path::PathBuf;

fn all(files: &[(&str, &str)]) -> Vec<Endpoint> {
    let source = |(rel, text): &(&str, &str)| RouteSource {
        path: PathBuf::from(format!("/p/{rel}")).into(),
        text: (*text).to_owned(),
    };
    endpoints(&files.iter().map(source).collect::<Vec<_>>())
}

fn urls(files: &[(&str, &str)]) -> Vec<String> {
    all(files).iter().map(|r| format!("{} {}", r.method, r.url)).collect()
}

fn sorted(mut urls: Vec<String>) -> Vec<String> {
    urls.sort();
    urls
}

#[test]
fn reads_the_patterns_of_a_servemux_and_of_the_default_one() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
)

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /tasks/{id}/", getTask)
	mux.HandleFunc("POST  example.com/tasks", h.create)
	mux.Handle("/files/{path...}", http.HandlerFunc(files))
	mux.HandleFunc("GET /{$}", home)
	http.HandleFunc("/ping", func(w http.ResponseWriter, r *http.Request) {})
	var other http.ServeMux
	other.HandleFunc("/zero", zero)
	handlers.HandleFunc("/not-a-router", nope)
}"#,
    )];
    assert_eq!(
        urls(&files),
        ["GET /tasks/{id}/", "POST /tasks", "ANY /files/{path}", "GET /", "ANY /ping", "ANY /zero"]
    );
}

#[test]
fn adds_what_stripprefix_cuts_off_and_nothing_for_a_router_that_sees_the_whole_path() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
)

func main() {
	api := http.NewServeMux()
	api.HandleFunc("/users", users)
	whole := http.NewServeMux()
	whole.HandleFunc("/admin/stats", stats)
	root := http.NewServeMux()
	root.Handle("/api/", logging(http.StripPrefix("/api", api)))
	root.Handle("/admin/", whole)
	http.ListenAndServe(":80", root)
}"#,
    )];
    assert_eq!(urls(&files), ["ANY /api/users", "ANY /admin/stats"]);
}

#[test]
fn follows_a_handler_that_hands_requests_to_its_routers_itself() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
)

type Handler struct { users *Users }
type Users struct { *http.ServeMux }
func NewUsers() *Users {
	u := &Users{ServeMux: http.NewServeMux()}
	u.HandleFunc("/users", u.list)
	return u
}
func (h *Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	http.StripPrefix("/api", h.users).ServeHTTP(w, r)
}
func New() *Handler { return &Handler{users: NewUsers()} }"#,
    )];
    assert_eq!(urls(&files), ["ANY /api/users"]);
}

#[test]
fn reads_verbs_any_handle_and_match_under_nested_groups() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
	"net/http"
)

const v1 = "/v" + "1"
func main() {
	r := gin.Default()
	r.RedirectTrailingSlash = false
	r.GET("/ping", func(c *gin.Context) {})
	api := r.Group("/api", auth())
	{
		users := api.Group(v1).Group("users/")
		users.GET("", list).POST("/", auth(), create)
		users.DELETE("/:id/files/*path", h.remove)
		users.Any("any", list)
		users.Handle(http.MethodPatch, "/:id", list)
		users.Match([]string{"GET", http.MethodPut}, "/match", list)
	}
	r.Static("/assets", "./assets")
}"#,
    )];
    assert_eq!(
        urls(&files),
        [
            "GET /ping",
            "GET /api/v1/users/",
            "POST /api/v1/users/",
            "DELETE /api/v1/users/{id}/files/{path}",
            "ANY /api/v1/users/any",
            "PATCH /api/v1/users/{id}",
            "GET /api/v1/users/match",
            "PUT /api/v1/users/match"
        ]
    );
}

#[test]
fn follows_a_group_into_another_packages_functions_and_methods() {
    let files = [
        (
            "backend/cmd/main.go",
            r#"package main

import (
	"github.com/gin-gonic/gin"
	"example.com/shop/internal/users"
	"example.com/shop/internal/posts"
)

func main() {
	r := gin.New()
	users.NewHandler(db).Register(r.Group("/users"))
	postHandler := posts.NewHandler()
	postHandler.Register(r.Group("/posts"))
	users.Admin(r.Group("/admin"))
	users.Admin(r.Group("/ops"))
}"#,
        ),
        (
            "backend/internal/users/h.go",
            r#"package users

type Handler struct{}
func (h *Handler) Register(rg *gin.RouterGroup) { rg.GET("/users", h.list) }
func Admin(rg *gin.RouterGroup) { rg.GET("/stats", stats) }"#,
        ),
        (
            "backend/internal/posts/h.go",
            r#"package posts

type Handler struct{}
func (h *Handler) Register(rg *gin.RouterGroup) { rg.GET("/posts", h.list) }
func Admin(rg *gin.RouterGroup) { rg.GET("/stats", stats) }"#,
        ),
    ];
    assert_eq!(urls(&files), ["GET /users/users", "GET /admin/stats", "GET /ops/stats", "GET /posts/posts"]);
    let files = [
        (
            "backend/cmd/main.go",
            r#"package main

import (
	"github.com/gin-gonic/gin"
	"example.com/shop/internal/users"
	"example.com/shop/internal/posts"
)

func main() {
	r := gin.New()
	users.NewHandler(db).Register(r.Group("/users"))
	postHandler := posts.NewHandler()
	postHandler.Register(r.Group("/posts"))
	users.Admin(r.Group("/admin"))
	users.Admin(r.Group("/ops"))
}"#,
        ),
        (
            "backend/internal/users/h.go",
            r#"package users

type Handler struct{}
func (h *Handler) Register(rg *gin.RouterGroup) { rg.GET("/users", h.list) }
func Admin(rg *gin.RouterGroup) { rg.GET("/stats", stats) }"#,
        ),
    ];
    assert_eq!(
        all(&files).iter().map(Endpoint::target).collect::<Vec<_>>(),
        ["users.Handler.list", "users.stats", "users.stats"]
    );
}

#[test]
fn follows_struct_fields_package_variables_results_and_a_range_over_an_interface() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

var root = gin.New()
type Server struct { api *gin.RouterGroup; *gin.Engine }
func NewServer(rg *gin.RouterGroup) *Server { return &Server{api: rg} }
func (s *Server) routes() { s.api.GET("/field", f) }
func group() (*gin.RouterGroup, error) { return root.Group("/result"), nil }
type Module interface { Mount(r *gin.Engine) }
type A struct{}
type B struct{}
func (A) Mount(r *gin.Engine) { r.GET("/a", f) }
func (B) Mount(r *gin.Engine) { r.GET("/b", f) }
func main() {
	NewServer(root.Group("/srv")).routes()
	g, err := group()
	g.GET("/x", f)
	for _, m := range []Module{A{}, B{}} { m.Mount(root) }
	s := &Server{Engine: gin.New()}
	s.GET("/embedded", f)
}"#,
    )];
    assert_eq!(sorted(urls(&files)), ["GET /a", "GET /b", "GET /embedded", "GET /result/x", "GET /srv/field"]);
}

#[test]
fn takes_each_assignment_for_what_follows_it_and_both_sides_of_a_branch() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

func main() {
	r := gin.New()
	g := r.Group("/a")
	g.GET("/1", f)
	g = g.Group("/b")
	g.GET("/2", f)
	if debug { g = r.Group("/debug") }
	g.GET("/3", f)
}"#,
    )];
    assert_eq!(urls(&files), ["GET /a/1", "GET /a/b/2", "GET /a/b/3", "GET /debug/3"]);
}

#[test]
fn reads_route_group_with_method_and_mount() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func main() {
	r := chi.NewRouter()
	r.Get("/", home)
	r.Route("/articles", func(r chi.Router) {
		r.With(paginate).Get("/", list)
		r.Route("/{id:[0-9]{1,3}}", func(r chi.Router) {
			r.Put("/", update)
			r.Method("DELETE", "/", http.HandlerFunc(remove))
			r.Get("/files/*", files)
		})
		r.Group(func(r chi.Router) { r.HandleFunc("/any", any) })
	})
	r.Mount("/admin", admin())
	r.Route("/named", named)
}
func named(r chi.Router) { r.Post("/x", x) }
func admin() http.Handler {
	r := chi.NewRouter()
	r.Get("/", adminIndex)
	r.Get("/accounts", accounts)
	return logger(r)
}"#,
    )];
    assert_eq!(
        urls(&files),
        [
            "GET /",
            "GET /articles",
            "PUT /articles/{id}",
            "DELETE /articles/{id}",
            "GET /articles/{id}/files/*",
            "ANY /articles/any",
            "POST /named/x",
            "GET /admin",
            "GET /admin/accounts"
        ]
    );
}

#[test]
fn mounts_the_routes_of_a_resource_in_another_package() {
    let files = [
        (
            "main.go",
            r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"example.com/shop/users"
)

func main() { r := chi.NewRouter(); r.Mount("/users", users.Resource{}.Routes()) }"#,
        ),
        (
            "users/users.go",
            r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

type Resource struct{}
func (rs Resource) Routes() chi.Router { r := chi.NewRouter(); r.Get("/{id}", rs.Get); return r }"#,
        ),
    ];
    assert_eq!(urls(&files), ["GET /users/{id}"]);
}

#[test]
fn reads_methods_before_and_after_the_handler_subrouters_and_routes_built_from_path() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/gorilla/mux"
)

func main() {
	r := mux.NewRouter().StrictSlash(true)
	r.HandleFunc("/health", health)
	s := r.PathPrefix("/products").Subrouter()
	s.HandleFunc("", list).Methods("GET", http.MethodPost).Name("products")
	s.HandleFunc("/{id:[0-9]+}", get).
		Methods(http.MethodDelete)
	gets := r.Methods("GET").Subrouter()
	gets.HandleFunc("/feed", feed)
	r.Path("/one").Methods("put").HandlerFunc(one)
	r.PathPrefix("/static/").Handler(http.FileServer(http.Dir(".")))
}"#,
    )];
    assert_eq!(
        urls(&files),
        ["ANY /health", "GET /products", "POST /products", "DELETE /products/{id}", "GET /feed", "PUT /one"]
    );
}

#[test]
fn reads_each_branch_from_the_value_before_it() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

func main() {
	r := gin.New()
	g := r.Group("/x")
	if a { g = g.Group("/a") } else if b { g = g.Group("/b") } else { g = g.Group("/c") }
	g.GET("/1", f)
	h := r
	switch mode {
	case 1:
		h = r.Group("/one")
	default:
		h = r.Group("/two")
	}
	h.GET("/2", f)
}"#,
    )];
    assert_eq!(urls(&files), ["GET /x/a/1", "GET /x/b/1", "GET /x/c/1", "GET /one/2", "GET /two/2"]);
}

#[test]
fn keeps_the_routers_a_helper_makes_apart() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func newRouter() *chi.Mux { r := chi.NewRouter(); r.Get("/healthz", ok); return r }
func users() chi.Router { r := newRouter(); r.Get("/u", f); return r }
func posts() (r chi.Router) { r = newRouter(); r.Get("/p", f); return }
func main() {
	r := newRouter()
	r.Mount("/users", users())
	r.Mount("/posts", posts())
}"#,
    )];
    assert_eq!(
        sorted(urls(&files)),
        ["GET /healthz", "GET /posts/healthz", "GET /posts/p", "GET /users/healthz", "GET /users/u"]
    );
}

#[test]
fn reads_what_a_helper_returns_with_the_arguments_of_each_call() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

func secured(g *gin.RouterGroup, path string) *gin.RouterGroup { s := g.Group(path); s.Use(auth); return s }
func main() {
	r := gin.New()
	secured(r.Group("/a"), "/x").GET("/1", f)
	secured(r.Group("/b"), "/y").GET("/2", f)
}"#,
    )];
    assert_eq!(urls(&files), ["GET /a/x/1", "GET /b/y/2"]);
}

#[test]
fn keeps_the_routers_behind_one_middleware_apart() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
)

func logged(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { next.ServeHTTP(w, r) })
}
func main() {
	a := http.NewServeMux()
	a.HandleFunc("/1", f)
	b := http.NewServeMux()
	b.HandleFunc("/2", f)
	b.HandleFunc("/routes", dump(a))
	http.Handle("/a/", logged(http.StripPrefix("/a", a)))
	http.Handle("/b/", http.StripPrefix("/b", logged(b)))
}
func dump(m *http.ServeMux) http.HandlerFunc { return func(w http.ResponseWriter, r *http.Request) {} }"#,
    )];
    assert_eq!(urls(&files), ["ANY /a/1", "ANY /b/2", "ANY /b/routes"]);
}

#[test]
fn finds_the_router_behind_a_types_own_servehttp() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

type S struct { m *http.ServeMux }
func (s *S) ServeHTTP(w http.ResponseWriter, r *http.Request) { s.m.ServeHTTP(w, r) }
func New() *S { s := &S{m: http.NewServeMux()}; s.m.HandleFunc("/u", f); return s }
type C struct { r chi.Router }
func (c *C) ServeHTTP(w http.ResponseWriter, r *http.Request) { c.r.ServeHTTP(w, r) }
func NewC() *C { c := &C{r: chi.NewRouter()}; c.r.Get("/v", f); return c }
func main() {
	http.Handle("/api/", http.StripPrefix("/api", New()))
	r := chi.NewRouter()
	r.Mount("/chi", NewC())
}"#,
    )];
    assert_eq!(urls(&files), ["ANY /api/u", "GET /chi/v"]);
}

#[test]
fn does_not_repeat_the_prefix_for_a_mux_that_a_nested_chi_router_hands_the_whole_path() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func api() chi.Router {
	r := chi.NewRouter()
	d := http.NewServeMux()
	d.HandleFunc("/api/debug/vars", vars)
	r.Mount("/debug", d)
	return r
}
func main() { r := chi.NewRouter(); r.Mount("/api", api()) }"#,
    )];
    assert_eq!(urls(&files), ["ANY /api/debug/vars"]);
}

#[test]
fn follows_the_callback_a_function_returns() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func users(db *DB) func(chi.Router) { return func(r chi.Router) { r.Get("/", list) } }
func main() { r := chi.NewRouter(); r.Route("/users", users(db)) }"#,
    )];
    assert_eq!(urls(&files), ["GET /users"]);
}

#[test]
fn follows_a_loop_over_registration_functions() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func users(r chi.Router) { r.Get("/users", f) }
func posts(r chi.Router) { r.Get("/posts", f) }
func main() {
	r := chi.NewRouter()
	r.Route("/api", func(r chi.Router) {
		for _, register := range []func(chi.Router){users, posts} { register(r) }
	})
}"#,
    )];
    assert_eq!(urls(&files), ["GET /api/users", "GET /api/posts"]);
}

#[test]
fn takes_a_types_own_methods_before_those_of_the_router_it_embeds() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

type S struct { *gin.Engine }
func (s *S) api() *gin.RouterGroup { return s.Engine.Group("/api") }
func (s *S) GET(path string, h gin.HandlerFunc) { s.Engine.GET("/own"+path, h) }
func main() { s := &S{Engine: gin.New()}; s.api().POST("/y", f); s.GET("/x", f); s.PUT("/z", f) }"#,
    )];
    assert_eq!(urls(&files), ["POST /api/y", "GET /own/x", "PUT /z"]);
}

#[test]
fn finds_the_type_a_constructor_returns_as_an_interface() {
    let files = [
        (
            "main.go",
            r#"package main

import (
	"github.com/gin-gonic/gin"
	"ex.com/shop/users"
	"ex.com/shop/orders"
)

func main() {
	v1 := gin.New().Group("/v1")
	users.NewHandler().Register(v1.Group("/u"))
	h := orders.NewHandler()
	h.Register(v1.Group("/o"))
}"#,
        ),
        (
            "users/users.go",
            r#"package users

type Handler interface { Register(rg *gin.RouterGroup) }
type handler struct{}
func NewHandler() Handler { return &handler{} }
func (h *handler) Register(rg *gin.RouterGroup) { rg.GET("/users", h.list) }
"#,
        ),
        (
            "orders/orders.go",
            r#"package orders

type Handler interface { Register(rg *gin.RouterGroup) }
type handler struct{}
func NewHandler() Handler { return &handler{} }
func (h *handler) Register(rg *gin.RouterGroup) { rg.GET("/orders", h.list) }
"#,
        ),
    ];
    assert_eq!(sorted(urls(&files)), ["GET /v1/o/orders", "GET /v1/u/users"]);
}

#[test]
fn gives_each_loop_over_controllers_its_own() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

type C interface { Register(rg *gin.RouterGroup) }
func (u *Users) Register(rg *gin.RouterGroup) { rg.GET("/users", f) }
func (a *Admin) Register(rg *gin.RouterGroup) { rg.GET("/stats", f) }
type Users struct{}
type Admin struct{}
func main() {
	r := gin.New()
	for _, c := range []C{&Users{}} { c.Register(r.Group("/api")) }
	for _, c := range []C{&Admin{}} { c.Register(r.Group("/admin")) }
}"#,
    )];
    assert_eq!(urls(&files), ["GET /api/users", "GET /admin/stats"]);
}

#[test]
fn leaves_out_what_a_callback_of_an_unknown_type_may_be() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func (u *Users) Routes(r chi.Router) { r.Get("/list", f) }
func (p *Posts) Routes(r chi.Router) { r.Get("/all", f) }
func (a *App) routes(r *chi.Mux) { r.Route("/users", a.deps.users.Routes); r.Route("/posts", a.deps.posts.Routes) }"#,
    )];
    assert!(urls(&files).is_empty());
}

#[test]
fn leaves_out_a_servemux_from_an_unknown_caller_when_one_is_behind_stripprefix() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
)

func (u *Users) Register(mux *http.ServeMux) { mux.HandleFunc("/users", f) }
func (p *Posts) Register(mux *http.ServeMux) { mux.HandleFunc("/posts", f) }
func (a *App) routes() {
	api := http.NewServeMux()
	a.deps.users.Register(api)
	a.deps.posts.Register(api)
	http.Handle("/api/", http.StripPrefix("/api", api))
}"#,
    )];
    assert!(urls(&files).is_empty());
}

#[test]
fn keeps_the_routes_of_a_router_that_one_of_its_handlers_calls_again() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

type S struct { router *chi.Mux }
func main() {
	r := chi.NewRouter()
	r.Get("/users", list)
	r.Post("/batch", func(w http.ResponseWriter, req *http.Request) { r.ServeHTTP(w, req) })
	s := &S{router: chi.NewRouter()}
	s.router.Get("/x", f)
	s.router.Post("/again", s.again)
}
func (s *S) again(w http.ResponseWriter, req *http.Request) { s.router.ServeHTTP(w, req) }"#,
    )];
    assert_eq!(urls(&files), ["GET /users", "POST /batch", "GET /x", "POST /again"]);
}

#[test]
fn reads_a_router_field_or_package_variable_made_from_itself() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/gorilla/mux"
)

type S struct { router *mux.Router }
var root = mux.NewRouter()
func (s *S) routes() {
	s.router = mux.NewRouter()
	s.router = s.router.PathPrefix("/api").Subrouter()
	s.router.HandleFunc("/users", list)
	root = root.PathPrefix("/v1").Subrouter()
	root.HandleFunc("/posts", list)
}"#,
    )];
    assert_eq!(urls(&files), ["ANY /api/users", "ANY /v1/posts"]);
}

#[test]
fn reads_the_routes_a_projects_own_wrapper_registers_where_it_is_called() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/gorilla/mux"
)

type App struct { Router *mux.Router }
func (a *App) Get(path string, f http.HandlerFunc) { a.Router.HandleFunc(path, f).Methods("GET") }
func (a *App) routes() {
	a.Router = mux.NewRouter()
	a.Get("/projects", a.list)
	a.Get("/projects/{id}", a.show)
}"#,
    )];
    assert_eq!(
        all(&files).iter().map(|r| format!("{} {} {} {}", r.method, r.url, r.method_name, r.line)).collect::<Vec<_>>(),
        ["GET /projects list 11", "GET /projects/{id} show 12"]
    );
}

#[test]
fn reads_a_prefix_passed_as_an_argument() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

func register(r *gin.Engine, prefix string) { r.Group(prefix).GET("/users", list) }
func main() { r := gin.New(); register(r, "/api"); register(r, os.Getenv("PREFIX")) }"#,
    )];
    assert_eq!(
        all(&files).iter().map(|r| format!("{} {} {}", r.method, r.url, r.line)).collect::<Vec<_>>(),
        ["GET /api/users 6"]
    );
}

#[test]
fn prefers_a_folders_own_name_over_what_a_versioned_import_may_be_called() {
    let files = [
        (
            "main.go",
            r#"package main

import (
	"github.com/gin-gonic/gin"
	"ex.com/shop/internal/users/v1"
	"ex.com/shop/users"
)

func main() { r := gin.New(); v1.Register(r.Group("/v1")); users.Register(r.Group("/now")) }"#,
        ),
        (
            "internal/users/v1/a.go",
            r#"package v1

func Register(g *gin.RouterGroup) { g.GET("/old", f) }
"#,
        ),
        (
            "users/a.go",
            r#"package users

func Register(g *gin.RouterGroup) { g.GET("/new", f) }
"#,
        ),
    ];
    assert_eq!(urls(&files), ["GET /v1/old", "GET /now/new"]);
}

#[test]
fn finds_an_imported_package_by_go_mod_not_by_a_folder_of_the_same_name() {
    let files = [
        (
            "go.mod",
            r#"module ex.com/shop

go 1.25
"#,
        ),
        (
            "users/r.go",
            r#"package x
import "github.com/gin-gonic/gin"
func Register(r *gin.RouterGroup) { r.GET("/a", f) }"#,
        ),
        (
            "admin/users/r.go",
            r#"package x
import "github.com/gin-gonic/gin"
func Register(r *gin.RouterGroup) { r.GET("/b", f) }"#,
        ),
        (
            "handlers/r.go",
            r#"package x
import "github.com/gin-gonic/gin"
func Register(r *gin.RouterGroup) { r.GET("/c", f) }"#,
        ),
        (
            "admin/main.go",
            r#"package main

import (
	"github.com/gin-gonic/gin"
	"ex.com/shop/users"
	"github.com/x/handlers"
)

func main() { r := gin.New(); users.Register(r.Group("/u")); handlers.Register(r.Group("/h")) }"#,
        ),
    ];
    assert_eq!(urls(&files), ["GET /u/a"]);
}

#[test]
fn knows_packages_in_version_folders_and_in_folders_a_go_name_can_t_have() {
    let files = [
        (
            "main.go",
            r#"package main

import (
	"github.com/gin-gonic/gin"
	"ex.com/shop/api/v1"
	"ex.com/shop/api/v2"
	"ex.com/shop/user-api"
)

func main() { r := gin.New(); v1.Register(r.Group("/v1")); v2.Register(r.Group("/v2")); userapi.Register(r.Group("/u")) }"#,
        ),
        (
            "api/v1/r.go",
            r#"package x
import "github.com/gin-gonic/gin"
func Register(r *gin.RouterGroup) { r.GET("/a", f) }"#,
        ),
        (
            "api/v2/r.go",
            r#"package x
import "github.com/gin-gonic/gin"
func Register(r *gin.RouterGroup) { r.GET("/b", f) }"#,
        ),
        (
            "user-api/r.go",
            r#"package x
import "github.com/gin-gonic/gin"
func Register(r *gin.RouterGroup) { r.GET("/c", f) }"#,
        ),
    ];
    assert_eq!(urls(&files), ["GET /v1/a", "GET /v2/b", "GET /u/c"]);
}

#[test]
fn reads_the_constants_of_a_file_without_routes() {
    let files = [
        (
            "main.go",
            r#"package main

import (
	"github.com/gin-gonic/gin"
)

func main() { r := gin.New(); r.GET(UsersPath, list) }"#,
        ),
        (
            "paths.go",
            r#"package main
const (
	api = "/api"
	UsersPath = api + "/users"
)
"#,
        ),
    ];
    assert_eq!(urls(&files), ["GET /api/users"]);
}

#[test]
fn has_no_route_whose_path_method_or_prefix_is_only_known_at_runtime() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

func main() {
	r := gin.New()
	r.GET(path(), f)
	r.GET("/"+name, f)
	r.Handle(method, "/x", f)
	r.Group(cfg.Prefix).GET("/y", f)
	for _, route := range routes { r.GET(route.Path, f) }
}
func register(rg *gin.RouterGroup) { rg.GET("/uncalled", f) }"#,
    )];
    assert!(urls(&files).is_empty());
}

#[test]
fn does_not_guess_between_same_named_methods_of_receivers_it_knows_nothing_about() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

type A struct{}
type B struct{}
func (A) Register(rg *gin.RouterGroup) { rg.GET("/a", f) }
func (B) Register(rg *gin.RouterGroup) { rg.GET("/b", f) }
func main() { r := gin.New(); deps.a.Register(r.Group("/x")); deps.b.Register(r.Group("/y")) }"#,
    )];
    assert!(urls(&files).is_empty());
}

#[test]
fn has_no_route_of_a_router_mounted_where_nothing_tells_which_one_it_is() {
    let files = [(
        "routes.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

type Users struct{}
type Posts struct{}
func (Users) Routes() chi.Router { r := chi.NewRouter(); r.Get("/{id}", f); return r }
func (Posts) Routes() chi.Router { r := chi.NewRouter(); r.Get("/all", f); return r }
func (a *App) routes() {
	r := chi.NewRouter()
	r.Mount("/users", a.deps.users.Routes())
	r.Mount("/posts", a.deps.posts.Routes())
}"#,
    )];
    assert!(urls(&files).is_empty());
}

#[test]
fn has_no_route_of_a_function_passed_on_as_a_value() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func versioned(r chi.Router, fn func(chi.Router)) { r.Route("/v1", fn) }
func users(r chi.Router) { r.Get("/users", list) }
func main() { versioned(chi.NewRouter(), users) }"#,
    )];
    assert!(urls(&files).is_empty());
}

#[test]
fn ignores_the_same_method_names_on_anything_else() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func main() {
	resp := client.Get("/users", nil)
	r.Header.Get("X-Id")
	cache.Delete("/users", 1)
}"#,
    )];
    assert!(urls(&files).is_empty());
}

#[test]
fn reads_a_long_chain_of_optional_middleware_in_reasonable_time() {
    let files = [(
        "main.go",
        r#"package main

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

func main() {
	var r chi.Router = chi.NewRouter()
	var h http.Handler = api()
	if c0 { h = wrap0(h); r = r.With(m0) }
	if c1 { h = wrap1(h); r = r.With(m1) }
	if c2 { h = wrap2(h); r = r.With(m2) }
	if c3 { h = wrap3(h); r = r.With(m3) }
	if c4 { h = wrap4(h); r = r.With(m4) }
	if c5 { h = wrap5(h); r = r.With(m5) }
	if c6 { h = wrap6(h); r = r.With(m6) }
	if c7 { h = wrap7(h); r = r.With(m7) }
	if c8 { h = wrap8(h); r = r.With(m8) }
	if c9 { h = wrap9(h); r = r.With(m9) }
	if c10 { h = wrap10(h); r = r.With(m10) }
	if c11 { h = wrap11(h); r = r.With(m11) }
	if c12 { h = wrap12(h); r = r.With(m12) }
	if c13 { h = wrap13(h); r = r.With(m13) }
	if c14 { h = wrap14(h); r = r.With(m14) }
	if c15 { h = wrap15(h); r = r.With(m15) }
	if c16 { h = wrap16(h); r = r.With(m16) }
	if c17 { h = wrap17(h); r = r.With(m17) }
	if c18 { h = wrap18(h); r = r.With(m18) }
	if c19 { h = wrap19(h); r = r.With(m19) }
	if c20 { h = wrap20(h); r = r.With(m20) }
	if c21 { h = wrap21(h); r = r.With(m21) }
	if c22 { h = wrap22(h); r = r.With(m22) }
	if c23 { h = wrap23(h); r = r.With(m23) }
	if c24 { h = wrap24(h); r = r.With(m24) }
	if c25 { h = wrap25(h); r = r.With(m25) }
	if c26 { h = wrap26(h); r = r.With(m26) }
	if c27 { h = wrap27(h); r = r.With(m27) }
	if c28 { h = wrap28(h); r = r.With(m28) }
	if c29 { h = wrap29(h); r = r.With(m29) }
	if c30 { h = wrap30(h); r = r.With(m30) }
	if c31 { h = wrap31(h); r = r.With(m31) }
	if c32 { h = wrap32(h); r = r.With(m32) }
	if c33 { h = wrap33(h); r = r.With(m33) }
	if c34 { h = wrap34(h); r = r.With(m34) }
	if c35 { h = wrap35(h); r = r.With(m35) }
	if c36 { h = wrap36(h); r = r.With(m36) }
	if c37 { h = wrap37(h); r = r.With(m37) }
	if c38 { h = wrap38(h); r = r.With(m38) }
	if c39 { h = wrap39(h); r = r.With(m39) }
	if c40 { h = wrap40(h); r = r.With(m40) }
	if c41 { h = wrap41(h); r = r.With(m41) }
	if c42 { h = wrap42(h); r = r.With(m42) }
	if c43 { h = wrap43(h); r = r.With(m43) }
	if c44 { h = wrap44(h); r = r.With(m44) }
	if c45 { h = wrap45(h); r = r.With(m45) }
	if c46 { h = wrap46(h); r = r.With(m46) }
	if c47 { h = wrap47(h); r = r.With(m47) }
	if c48 { h = wrap48(h); r = r.With(m48) }
	if c49 { h = wrap49(h); r = r.With(m49) }
	if c50 { h = wrap50(h); r = r.With(m50) }
	if c51 { h = wrap51(h); r = r.With(m51) }
	if c52 { h = wrap52(h); r = r.With(m52) }
	if c53 { h = wrap53(h); r = r.With(m53) }
	if c54 { h = wrap54(h); r = r.With(m54) }
	if c55 { h = wrap55(h); r = r.With(m55) }
	if c56 { h = wrap56(h); r = r.With(m56) }
	if c57 { h = wrap57(h); r = r.With(m57) }
	if c58 { h = wrap58(h); r = r.With(m58) }
	if c59 { h = wrap59(h); r = r.With(m59) }
	r.Get("/x", f)
	http.Handle("/api/", http.StripPrefix("/api", h))
}
func api() http.Handler { m := http.NewServeMux(); m.HandleFunc("/y", f); return m }"#,
    )];
    assert_eq!(urls(&files), ["GET /x", "ANY /api/y"]);
}

#[test]
fn ends_on_values_defined_by_themselves() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

var log = newLog()
var r = r.Group("/r")
func newLog() *Log { return log.With("a") }
func again(g *gin.RouterGroup) { g.GET("/x", f); again(g.Group("/y")) }
func main() { log = log.With("b"); log.GET("/z", f); r.GET("/w", f); again(gin.New().Group("/g")) }"#,
    )];
    assert!(urls(&files).iter().any(|u| u == "GET /g/x"));
}

#[test]
fn places_a_route_on_its_own_line_of_a_chain_after_code_the_grammar_has_no_rule_for() {
    let files = [(
        "main.go",
        r#"package main

import (
	"github.com/gin-gonic/gin"
)

func main() {
	r := gin.New()
	r.UseRawPath = true
	for range ticks { tick() }
	r.
		GET("/a", f).
		POST("/b", f)
}"#,
    )];
    assert_eq!(
        all(&files)
            .iter()
            .map(|r| &files[0].1.lines().nth(r.line as usize).unwrap()[r.col as usize..][..9])
            .collect::<Vec<_>>(),
        ["GET(\"/a\",", "POST(\"/b\""]
    );
}

#[test]
fn reads_a_file_with_a_byte_order_mark() {
    let files = [(
        "main.go",
        concat!(
            "\u{feff}",
            r#"package main

import (
	"github.com/gin-gonic/gin"
)

func main() { gin.New().GET("/x", f) }"#
        ),
    )];
    assert_eq!(urls(&files), ["GET /x"]);
}

#[test]
fn knows_an_import_by_its_alias_and_package_name_and_a_local_variable_that_hides_it() {
    let files = [
        (
            "a/main.go",
            r#"package main

import (
	web "github.com/gin-gonic/gin"
)

func main() { r := web.New(); r.GET("/alias", f) }"#,
        ),
        (
            "b/main.go",
            r#"package main

import (
	"net/http"
	"github.com/gorilla/mux"
)

func main() { mux := http.NewServeMux(); mux.HandleFunc("GET /hidden", f) }"#,
        ),
    ];
    assert_eq!(urls(&files), ["GET /alias", "GET /hidden"]);
}
