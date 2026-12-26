//! The cases of the web version's `semantic/php/*.test.ts` for [`super::php_rewrites`]. `‸` is the caret.

use crate::{Intention, IntentionStyle, LanguageId, Syntax};

enum Is {
    Text(&'static str),
    /// The text has this in it; an empty one only asks for the intention.
    Contains(&'static str),
    Lacks(&'static str),
    Absent,
}
use Is::{Absent, Contains, Lacks, Text};

fn at_caret(marked: &str, level: Option<&str>) -> (String, Vec<Intention>) {
    let at = marked.find('‸').expect("a caret");
    let text = marked.replacen('‸', "", 1);
    let style = IntentionStyle { unit: "    ".into(), php_level: level.map(str::to_owned) };
    let found = Syntax::new().intentions(&LanguageId::new("php"), &text, at..at, &style);
    (text, found)
}

fn check(title: &str, cases: &[(&str, Is)]) {
    let mut wrong = Vec::new();
    for (marked, is) in cases {
        let (text, found) = at_caret(marked, None);
        let done = found.iter().find(|i| i.title.starts_with(title)).map(|intention| {
            let mut out = text.clone();
            for (range, insert) in intention.edits.iter().rev() {
                out.replace_range(range.clone(), insert);
            }
            out
        });
        let (ok, expected) = match (is, &done) {
            (Text(t), done) => (done.as_deref() == Some(*t), format!("{t:?}")),
            (Contains(t), done) => (done.as_ref().is_some_and(|d| d.contains(t)), format!("with {t:?}")),
            (Lacks(t), done) => (done.as_ref().is_some_and(|d| !d.contains(t)), format!("without {t:?}")),
            (Absent, done) => (done.is_none(), "nothing".to_owned()),
        };
        if !ok {
            wrong.push(format!("{marked:?}\n  expected {expected}\n  actual   {done:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} cases:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
}

#[test]
fn arrays_get_the_short_syntax() {
    check(
        "Convert to short array syntax",
        &[
            ("<?php $a = ‸array(1, 'k' => 2, ...$y);", Text("<?php $a = [1, 'k' => 2, ...$y];")),
            ("<?php return ‸array();", Text("<?php return [];")),
            ("<?php $a = ‸ARRAY (&$x,);", Text("<?php $a = [&$x,];")),
            ("<?php function f(array $a = ‸array()): array {}", Text("<?php function f(array $a = []): array {}")),
            ("<?php ‸array($o, 'm')(array_map($f, $a));", Text("<?php [$o, 'm'](array_map($f, $a));")),
            (
                "<?php $a = ‸array(\n    'array(1)', // array(2)\n    (3),\n);",
                Text("<?php $a = [\n    'array(1)', // array(2)\n    (3),\n];"),
            ),
            ("<?php $a = ‸array /* ids */ (1);", Text("<?php $a = /* ids */ [1];")),
            (
                "<?php $a = ‸array(array(), [array(1)], f(array(2)), fn(array $x) => array($x));",
                Text("<?php $a = [[], [[1]], f([2]), fn(array $x) => [$x]];"),
            ),
            ("<?php $a = array(‸array(1), array(2));", Text("<?php $a = array([1], array(2));")),
            (
                "<?php $a = ‸array(User::new(), Foo::list(array(1)), f(default: 1), X::match(array(2)));",
                Text("<?php $a = [User::new(), Foo::list([1]), f(default: 1), X::match([2])];"),
            ),
            (
                "<?php $a = ‸array(Foo::array(1), function () { Foo::array(array(2)); });",
                Text("<?php $a = [Foo::array(1), function () { Foo::array([2]); }];"),
            ),
            ("<?php $a = ‸array($x |> f(...), array(1));", Text("<?php $a = [$x |> f(...), [1]];")),
            ("<?php $a = arr‸ay(1);", Text("<?php $a = [1];")),
            ("<?php $a = array‸(1);", Text("<?php $a = [1];")),
            ("<?php $a = array(‸1);", Text("<?php $a = [1];")),
            ("<?php $a = array(1‸);", Absent),
            ("<?php $a =‸ array(1);", Absent),
            ("<?php $a = array(f(‸1));", Absent),
            ("<?php $a = ‸[1];", Absent),
            ("<?php $a = (‸array) $b;", Absent),
            ("<?php function f(‸array $a) {}", Absent),
            ("<?php ‸list($a) = $b;", Absent),
            ("<?php ‸array_map($f, $a);", Absent),
            ("<?php $o->‸array(1);", Absent),
            ("<?php $o?->‸array(1);", Absent),
            ("<?php Foo::‸array(1);", Absent),
            ("<?php Foo::\n    ‸array(1);", Absent),
            ("<?php Foo::/* c */‸array(1);", Absent),
            ("<?php Foo:: // c\n  # d\n  ‸array(1);", Absent),
            ("<?php $a = Foo::‸array(1);", Absent),
            ("<?php f(‸array: 1);", Absent),
            ("<?php f(‸array: array(1));", Absent),
            ("<?php class A { function ‸array($a) {} }", Absent),
            ("<?php $a = 'arr‸ay(1)';", Absent),
            ("<?php // arr‸ay(1)", Absent),
            ("<?php $a = ‸array(1, 2;", Absent),
            ("<?php $a = ‸array(1 2);", Absent),
            ("<?php $a = ‸array(1, array(2);\n$b = array(3));", Absent),
            ("<?php $a = ‸array(array(1);", Absent),
        ],
    );
}

#[test]
fn properties_are_promoted() {
    check(
        "Convert to promoted property",
        &[
            (
                "<?php\nclass User\n{\n    private int $i‸d;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Text(
                    "<?php\nclass User\n{\n    protected readonly ?string $name;\n\n    public function __construct(private int $id, ?string $name = null)\n    {\n        $this->name = $name;\n    }\n}\n",
                ),
            ),
            (
                "<?php\nclass User\n{\n    ‸private int $id;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Contains("(private int $id,"),
            ),
            (
                "<?php\nclass User\n{\n    private int $id‸;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Contains("(private int $id,"),
            ),
            (
                "<?php\nclass User\n{\n    private int $id;\n\n    protected readonly ?string $name;\n\n    public function __construct(‸int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Contains("(private int $id,"),
            ),
            (
                "<?php\nclass User\n{\n    private int $id;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id‸, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Contains("(private int $id,"),
            ),
            (
                "<?php\n‸class User\n{\n    private int $id;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Absent,
            ),
            (
                "<?php\nclass User\n{\n    private int $id;\n\n    protected readonly ?string $name;\n\n    public function‸ __construct(int $id, ?string $name = null)\n    {\n        $this->id = $id;\n        $this->name = $name;\n    }\n}\n",
                Absent,
            ),
            (
                "<?php\nclass User\n{\n    private int $id;\n\n    protected readonly ?string $name;\n\n    public function __construct(int $id, ?string $name = null)\n    {\n        $this->id‸ = $id;\n        $this->name = $name;\n    }\n}\n",
                Absent,
            ),
            (
                "<?php\ntrait T { ‸var $x; function __construct($x) { $this->x = $x; } }",
                Text("<?php\ntrait T { function __construct(public $x) {} }"),
            ),
            (
                "<?php\nclass A { private $x; function __construct($x) { $this->x = $x; } function f() { return new class(1) { ‸private $x; function __construct($x) { $this->x = $x; f(); } }; } }",
                Text(
                    "<?php\nclass A { private $x; function __construct($x) { $this->x = $x; } function f() { return new class(1) { function __construct(private $x) { f(); } }; } }",
                ),
            ),
            (
                "<?php\nclass A\n{\n    /**\n     * @var int[]\n     */\n    #[Id]\n    private array $x‸;\n\n    private int $y;\n\n    public function __construct(array $x, int $y)\n    {\n        $this->x = $x;\n        $this->y = $y;\n    }\n}",
                Text(
                    "<?php\nclass A\n{\n    private int $y;\n\n    public function __construct(\n        /**\n         * @var int[]\n         */\n        #[Id]\n        private array $x,\n        int $y,\n    ) {\n        $this->y = $y;\n    }\n}",
                ),
            ),
            (
                "<?php\nclass A\n{\n    /** @var int[] */\n    private array $x‸;\n\n    public function __construct(\n        #[Tag] array $x,\n        int $y,\n    ) {\n        f();\n        $this->x = $x;\n    }\n}",
                Text(
                    "<?php\nclass A\n{\n    public function __construct(\n        /** @var int[] */\n        #[Tag] private array $x,\n        int $y,\n    ) {\n        f();\n    }\n}",
                ),
            ),
            (
                "<?php\nclass A {\n    /** Y. */\n    private $y;\n\n    /** X. */\n    private $x‸;\n\n    /** New. */\n    function __construct($x, $y) {\n        $this->x = $x;\n        $this->y = $y;\n    }\n}",
                Text(
                    "<?php\nclass A {\n    /** Y. */\n    private $y;\n\n    /** New. */\n    function __construct(\n        /** X. */\n        private $x,\n        $y,\n    ) {\n        $this->y = $y;\n    }\n}",
                ),
            ),
            ("<?php\nclass A { /** X. */ private $x‸; /** Y. */ function __construct($x) { $this->x = $x; } }", Absent),
            (
                "<?php\nclass A {\n    /** Id. */\n    private $x‸;\n    function __construct(\n        $x, // the id\n        $y // the name\n    ) { $this->x = $x; }\n}",
                Text(
                    "<?php\nclass A {\n    function __construct(\n        /** Id. */\n        private $x, // the id\n        $y // the name\n    ) {}\n}",
                ),
            ),
            (
                "<?php\nclass A {\n    /** Id. */\n    private $x‸;\n    function __construct($x, /* c */) { $this->x = $x; }\n}",
                Absent,
            ),
            (
                "<?php\nclass A {\n    /** Id. */\n    private $x‸;\n    function __construct(/* c */ $x) { $this->x = $x; }\n}",
                Absent,
            ),
            (
                "<?php\nclass A {\n    #[D('a\n    b')]\n    private $x‸;\n    function __construct($x) { $this->x = $x; }\n}",
                Text(
                    "<?php\nclass A {\n    function __construct(\n        #[D('a\n    b')]\n        private $x,\n    ) {}\n}",
                ),
            ),
            ("<?php\nclass A { private $x‸; function __construct($x) /* c */ { $this->x = $x; } }", Absent),
            (
                "<?php\nclass A {\n    private $y; /* seconds */\n    private $x‸;\n    function __construct($x) { $this->x = $x; }\n}",
                Absent,
            ),
            (
                "<?php\nclass A { private int $x‸; function __construct(#[Tag] int $x = 1 + 2, ...$r) { $this->x = $x; } }",
                Contains("__construct(#[Tag] private int $x = 1 + 2, ...$r) {"),
            ),
            (
                "<?php\nclass A { private ?Foo $x‸; function __construct(null|foo $x) { $this->x = $x; } }",
                Contains("__construct(private null|foo $x) {"),
            ),
            (
                "<?php\nclass A { private A|B $x‸; function __construct(B | A $x) { $this->x = $x; } }",
                Contains("__construct(private B | A $x) {"),
            ),
            ("<?php\nclass A { private $x‸; function __construct(int $x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private int $x‸; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private ?int $x‸; function __construct(int $x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private int $x‸; function __construct(int $x = null) { $this->x = $x; } }", Absent),
            (
                "<?php\nclass A { private ?int $x‸; function __construct(int $x = null) { $this->x = $x; } }",
                Contains("__construct(private ?int $x = null) {"),
            ),
            (
                "<?php\nclass A { private int|null $x‸; function __construct(int $x = NULL) { $this->x = $x; } }",
                Contains("__construct(private int|null $x = NULL) {"),
            ),
            (
                "<?php\nclass A { private ?int $x‸; function __construct(int $x = /* none */ \\null) { $this->x = $x; } }",
                Contains("__construct(private ?int $x = /* none */ \\null) {"),
            ),
            (
                "<?php\nclass A { private mixed $x‸; function __construct(mixed $x = null) { $this->x = $x; } }",
                Contains("__construct(private mixed $x = null) {"),
            ),
            ("<?php\nclass A { private $x‸ = 1; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸, $y; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private static $x‸; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { final protected $x‸; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { public $x‸ { get => 1; } function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; // seconds\n function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { // seconds\nprivate $x‸; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private /* c */ $x‸; function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct(&$x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct(...$x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct(private $x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($y) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) {  } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x = $y; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x = &$x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x ??= $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x = trim($x); } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x[] = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $that->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->$x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { if ($y) { $this->x = $x; } } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->y = $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->x = $x; // why\n } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { // why\n$this->x = $x; } }", Absent),
            ("<?php\nabstract class A { ‸private $x; abstract function __construct($x); }", Absent),
            ("<?php\nclass A { ‸private $x; function f($x) { $this->x = $x; } }", Absent),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $this->y = $x; $this->x = $x; } }",
                Contains("__construct(private $x, $y) {"),
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $this->y = new Foo($x->a()); $this->x = $x; } }",
                Contains("__construct(private $x, $y) {"),
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { if ($x < 0 || !$x) { throw new E(\"Bad $x\"); } $this->x = $x; } }",
                Contains("__construct(private $x, $y) {"),
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $f = function () { return 1; }; $this->x = $x; } }",
                Contains("__construct(private $x, $y) {"),
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { strlen($y); $this->x = $x; } }",
                Contains("__construct(private $x, $y) {"),
            ),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $x = trim($x); $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $x ??= 1; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $x++; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { --$x; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $x[] = 1; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { [$x] = $y; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $z = &$x; $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { sort($x); $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { unset($x); $this->x = $x; } }", Absent),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { foreach ($y as $x) {} $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $f = function () use (&$x) {}; $this->x = $x; } }",
                Absent,
            ),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { extract($y); $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $$y = 1; $this->x = $x; } }", Absent),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { require 'boot.php'; $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { if (isset($this->x)) { f(); } $this->x = $x; } }",
                Absent,
            ),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { $this->init(); $this->x = $x; } }", Absent),
            ("<?php\nclass A { private $x‸; function __construct($x, $y) { self::boot(); $this->x = $x; } }", Absent),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { Base::__construct(); $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { parent::__construct(); $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $this->y = new Foo($x); $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { register($this); $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { $n = $this->{$y}; $this->x = $x; } }",
                Absent,
            ),
            (
                "<?php\nclass A { private $x‸; function __construct($x, $y) { if ($y) { return; } $this->x = $x; } }",
                Absent,
            ),
            ("<?php\nclass A { ‸private $x function __construct($x) { $this->x = $x; } }", Absent),
            ("<?php\nclass A { ‸private $x; function __construct($x, ) { $this->x = $x; $y = ; } }", Absent),
            ("<?php\nclass A { ‸private $x; }", Absent),
            ("<?php\n?><script>class A { ‸x; constructor(x) { this.x = x; } }</script>", Absent),
        ],
    );
}

#[test]
fn closures_and_arrow_functions() {
    check(
        "Convert ",
        &[
            ("<?php $f = ‸function ($x) {\n    return $x + 1;\n};", Text("<?php $f = fn($x) => $x + 1;")),
            ("<?php $f = ‸fn($x) => $x + 1;", Text("<?php $f = function ($x) {\n    return $x + 1;\n};")),
            (
                "<?php $a = $b = 1;\n$f = static ‸function &(A|B $x, int ...$r) use ($a, $b): ?int {\n    return $a + $x + $b;\n};",
                Text("<?php $a = $b = 1;\n$f = static fn&(A|B $x, int ...$r): ?int => $a + $x + $b;"),
            ),
            (
                "<?php $a = $b = 1;\n$f = static ‸fn&(A|B $x, int ...$r): ?int => $a + $x + $b;",
                Text(
                    "<?php $a = $b = 1;\n$f = static function &(A|B $x, int ...$r) use ($a, $b): ?int {\n    return $a + $x + $b;\n};",
                ),
            ),
            (
                "<?php array_map(‸function ($x) use ($y, $z,) { return $x * $y; }, $l);",
                Text("<?php array_map(fn($x) => $x * $y, $l);"),
            ),
            ("<?php $f = FUNCTION‸($x){return($x);};", Text("<?php $f = fn($x) => ($x);")),
            (
                "<?php $f = function ($x) ‸{ return function ($y) use ($x) { return $x . $y; }; };",
                Text("<?php $f = fn($x) => function ($y) use ($x) { return $x . $y; };"),
            ),
            (
                "<?php $f = function ($x) { return function ($y) u‸se ($x) { return $x . $y; }; };",
                Text("<?php $f = function ($x) { return fn($y) => $x . $y; };"),
            ),
            ("<?php $f = function ($x) { return function ($y) use ($x) { return $x ‸. $y; }; };", Absent),
            ("<?php $f = fn($x) => $x ‸+ 1;", Absent),
            (
                "<?php \n    $q = f(‸function ($x) {\n        return $x\n            ->a('\n        text')\n\n            ->b();\n    });",
                Text("<?php \n    $q = f(fn($x) => $x\n        ->a('\n        text')\n\n        ->b());"),
            ),
            (
                "<?php \n    $q = f(‸fn($x) => $x\n        ->a('\n        text')\n\n        ->b());",
                Text(
                    "<?php \n    $q = f(function ($x) {\n        return $x\n            ->a('\n        text')\n\n            ->b();\n    });",
                ),
            ),
            ("<?php $f = ‸fn() => [1, function () { ?>\n<b>\n<?php }];", Contains("?>\n<b>\n<?php }];\n};")),
            (
                "<?php $f = ‸fn($x) =>\n    $x\n        ->a();",
                Text("<?php $f = function ($x) {\n    return $x\n        ->a();\n};"),
            ),
            (
                "<?php function g($n) { return ‸fn($l) => preg_match('/x/', $l, $m) ? $m[$n] : null; }",
                Contains(") use ($n)"),
            ),
            ("<?php function g($a) { return ‸fn() => $a . $this->x . $_GET['a'] . A::$s; }", Contains(") use ($a)")),
            ("<?php class A { function g($a) { return ‸fn() => $a; } }", Contains(") use ($a)")),
            ("<?php function g() { return fn($a) => ‸fn($b) => $a + $b; }", Contains(") use ($a)")),
            (
                "<?php $f = function ($a) use ($c) { return ‸fn() => $a + $c + $d; }; $d = 1;",
                Contains(") use ($a, $c)"),
            ),
            ("<?php $m = 'a'; $n = 'b'; $f = ‸fn($x) => A::$m($x) + A::$n;", Contains(") use ($m)")),
            ("<?php function g($o, $p) { return ‸fn() => $o::$$p; }", Contains(") use ($o, $p)")),
            ("<?php function g($_DB) { return ‸fn() => <<<X\n $_DB\nX; }", Contains(") use ($_DB)")),
            ("<?php function g() { $x = \"${_GET['a']}\"; return ‸fn() => \"${_GET['a']}\"; }", Lacks(") use (")),
            ("<?php function g() { $x = f(‸fn() => $x); }", Lacks(") use (")),
            ("<?php function g() { [$x, $y] = [‸fn() => $x, 1]; }", Lacks(") use (")),
            ("<?php function g() { $x = f($y = 1, ‸fn() => $y); }", Contains(") use ($y)")),
            ("<?php function g($i) { $x[$i] = ‸fn() => $i; }", Contains(") use ($i)")),
            ("<?php function g() { $f = ‸fn($x) => $x instanceof $c; $c = 1; }", Lacks(") use (")),
            ("<?php function g() { $f = ‸fn($x) => $f; }", Lacks(") use (")),
            (
                "<?php function g() { foreach ([1] as $i) { $f = ‸fn() => $c + $i; $c = 1; } }",
                Contains(") use ($c, $i)"),
            ),
            ("<?php function g() { $s = <<<X\n \\$later\n X; $f = ‸fn() => $later ?? 1; }", Lacks(") use (")),
            (
                "<?php function g($l) { $a = array_map(fn($s) => preg_match('/x/', $s, $m) ? $m[1] : null, $l); return array_map(‸fn($s) => preg_match('/x/', $s, $m) ? $m[1] : null, $a); }",
                Lacks(") use ("),
            ),
            ("<?php function g() { return fn() => [$m = 1, ‸fn() => $m]; }", Contains(") use ($m)")),
            ("<?php $f = ‸fn($i) => $i . $suffix;", Absent),
            ("<?php $f = ‸function ($i) { return $i . $suffix; };", Absent),
            ("<?php function g($data) { extract($data); return ‸fn($i) => $i . $suffix; }", Absent),
            ("<?php function g($n) { f($$n, `ls`); return ‸fn($i) => $i . $suffix; }", Absent),
            ("<?php function g($n) { $$n = 1; return ‸fn($i) => $i . $suffix; }", Absent),
            ("<?php function g() { require 'a.php'; return ‸fn($i) => $i . $suffix; }", Absent),
            ("<?php function g($data) { extract($data); return ‸fn($i) => $i . $data; }", Contains(") use ($data)")),
            (
                "<?php class A { public $a { get { $w = 1; return $w; } set { $this->f = ‸fn() => $w ?? $value; } } }",
                Contains(") use ($value)"),
            ),
            ("<?php class A { public $a { get => f(‸fn() => $value ?? 1); } }", Lacks(") use (")),
            (
                "<?php class A { public $a { get { $w = 1; return $w; } set(int $v) { $this->f = ‸fn() => $v ?? $value; } } }",
                Contains(") use ($v)"),
            ),
            (
                "<?php class A { public $a { get { $w = 1; return $w; } set => f(‸fn() => $value); } }",
                Contains(") use ($value)"),
            ),
            ("<?php $a = $b = $c = 1;\n$f = ‸fn($p) => \"$a {$b[1]} ${c} \\$p\";", Contains(") use ($a, $b, $c)")),
            ("<?php $a = $b = $c = 1;\n$f = ‸fn($p) => \"${c[1]}\";", Contains(") use ($c)")),
            (
                "<?php $a = $b = $c = 1;\n$f = ‸fn($p) => <<<X\n  $a {$b->c} {$_GET['x']}\n  X;",
                Contains(") use ($a, $b)"),
            ),
            ("<?php $a = $b = $c = 1;\n$f = ‸fn($p) => <<<'X'\n  $a\n  X;", Lacks(") use (")),
            ("<?php $a = $b = $c = 1;\n$f = ‸fn($p) => `ls $a`;", Contains(") use ($a)")),
            (
                "<?php $a = $b = $c = 1;\n$f = ‸fn($p) => function ($b) use (&$a) { $c = 1; return $c; };",
                Contains(") use ($a)"),
            ),
            ("<?php $a = $b = $c = 1;\n$f = ‸fn($p) => fn($a) => $a + $b;", Contains(") use ($b)")),
            (
                "<?php $a = $b = $c = 1;\n$f = ‸fn($p) => new class($a) { public $b = 1; function f($c) { return $c; } };",
                Contains(") use ($a)"),
            ),
            ("<?php $f = ‸fn() => throw new E();", Text("<?php $f = function () {\n    throw new E();\n};")),
            ("<?php $f = ‸fn(): never => exit(1);", Text("<?php $f = function (): never {\n    exit(1);\n};")),
            ("<?php $f = ‸function () { return; };", Absent),
            ("<?php $f = ‸function () {};", Absent),
            ("<?php $f = ‸function () { f(); return 1; };", Absent),
            ("<?php $f = ‸function () { return 1; return 2; };", Absent),
            ("<?php $f = ‸function () { // why\n return 1; };", Absent),
            ("<?php $f = ‸function () { return 1; /* why */ };", Absent),
            ("<?php $f = ‸function () { return 1 /* why */; };", Absent),
            ("<?php $f = ‸function () /* why */ { return 1; };", Absent),
            ("<?php $f = ‸function () { ?> x <?php return 1; };", Absent),
            ("<?php $f = ‸function () use (&$a) { return $a; };", Absent),
            ("<?php $f = ‸function () use ($a) { return compact('a'); };", Absent),
            ("<?php $f = ‸function () use ($a, $n) { return $$n; };", Absent),
            ("<?php $f = ‸function () use ($a) { return include 'a.php'; };", Absent),
            ("<?php $f = ‸function () use ($a) { return require_once 'a.php'; };", Absent),
            ("<?php $f = ‸function () use ($a, $n) { return \"${$n}\"; };", Absent),
            ("<?php $f = ‸function () use ($a) { return \"${'a'}\"; };", Absent),
            ("<?php $f = ‸function () use ($a, $n) { return \"${$n} ${a}\"; };", Absent),
            ("<?php $f = ‸function () use ($a) { return compact('a') . `ls`; };", Absent),
            ("<?php $f = ‸function ($x) use (\n  $a, // why\n  $b\n) { return $x + $a; };", Absent),
            ("<?php $f = ‸function () use ($a, $n) { return <<<X\n  {$$n}\n  X; };", Absent),
            ("<?php ?><script>a.map(‸function (x) { return x + 1; });</script>", Absent),
            ("<?php ‸function f() { return 1; }", Absent),
            ("<?php class A { ‸function f() { return 1; } }", Absent),
            ("<?php $f = '‸function () { return 1; }';", Absent),
            ("<?php $a = 1; $f = ‸function () { return isset($a); };", Absent),
            ("<?php $a = 1; $f = ‸function () { return <<<X\n  $a\n  X; };", Absent),
            (
                "<?php function g() { return ‸function ($l) { return preg_match('/x/', $l, $m) ? $m[1] : null; }; }",
                Text("<?php function g() { return fn($l) => preg_match('/x/', $l, $m) ? $m[1] : null; }"),
            ),
            ("<?php $f = ‸function () { return 1; } and g();", Absent),
            ("<?php $x = $a |> ‸function ($x) { return $x; };", Absent),
            ("<?php $x = $a |> /* c */ ‸function ($x) { return $x; };", Absent),
            ("<?php $x = $a |> // c\n  # d\n  ‸function ($x) { return $x; };", Absent),
            ("<?php $x = new #[T(‸static function () { return 1; })] class {};", Absent),
            ("<?php $x = $a |> ‸fn($x) => $x |> g(...);", Absent),
            ("<?php class A { public $f = ‸static function () { return 1; }; }", Absent),
            ("<?php class A { const F = ‸static function () { return 1; }; }", Absent),
            ("<?php function g($f = ‸static function () { return 1; }) {}", Absent),
            ("<?php class A { function __construct(private $f = ‸static function () { return 1; }) {} }", Absent),
            ("<?php #[T(‸static function () { return 1; })] function g() {}", Absent),
            ("<?php $x = (‸function () { return 1; })();", Text("<?php $x = (fn() => 1)();")),
            ("<?php $x = $c ? ‸function () { return 1; } : 2;", Text("<?php $x = $c ? fn() => 1 : 2;")),
            ("<?php $x = g(default: ‸fn() => 1);", Text("<?php $x = g(default: function () {\n    return 1;\n});")),
            ("<?php $f = ‸fn() => 1 and g();", Text("<?php $f = function () {\n    return 1 and g();\n};")),
            ("<?php $x = $c ?? ‸function () { return 1; };", Text("<?php $x = $c ?? fn() => 1;")),
            ("<?php $f = ‸function () { return 1; ", Absent),
            ("<?php $f = ‸function ( { return 1; };", Absent),
            ("<?php $f = ‸fn($x) => ;", Absent),
            (
                "<?php f(‸fn($t) => Str::match('a'.g('b', 'c').'d', $t));",
                Text("<?php f(function ($t) {\n    return Str::match('a'.g('b', 'c').'d', $t);\n});"),
            ),
            (
                "<?php f(‸function ($t) { return Str::match('a', $t); });",
                Text("<?php f(fn($t) => Str::match('a', $t));"),
            ),
        ],
    );
}

#[test]
fn an_if_inverts() {
    check(
        "Invert if statement",
        &[
            (
                "<?php ‸if ($ok) { // yes\n    a('}');\n} else {\n    b(<<<X\n  }\n  X);\n} // end if\nc();",
                Text("<?php if (!$ok) {\n    b(<<<X\n  }\n  X);\n} else { // yes\n    a('}');\n} // end if\nc();"),
            ),
            ("<?php ‸if ($ok) { a(); } else { b(); }", Text("<?php if (!$ok) { b(); } else { a(); }")),
            ("<?php ‸if (!$ok) { a(); } else { b(); }", Text("<?php if ($ok) { b(); } else { a(); }")),
            ("<?php ‸if (! $ok) { a(); } else { b(); }", Text("<?php if ($ok) { b(); } else { a(); }")),
            ("<?php ‸if (!!$ok) { a(); } else { b(); }", Text("<?php if (!$ok) { b(); } else { a(); }")),
            ("<?php ‸if (!($a < $b)) { a(); } else { b(); }", Text("<?php if ($a < $b) { b(); } else { a(); }")),
            ("<?php ‸if (true) { a(); } else { b(); }", Text("<?php if (false) { b(); } else { a(); }")),
            ("<?php ‸if (FALSE) { a(); } else { b(); }", Text("<?php if (TRUE) { b(); } else { a(); }")),
            ("<?php ‸if ($a === null) { a(); } else { b(); }", Text("<?php if ($a !== null) { b(); } else { a(); }")),
            ("<?php ‸if ($a != 1) { a(); } else { b(); }", Text("<?php if ($a == 1) { b(); } else { a(); }")),
            ("<?php ‸if ($a <> 1) { a(); } else { b(); }", Text("<?php if ($a == 1) { b(); } else { a(); }")),
            ("<?php ‸if ($a < $b) { a(); } else { b(); }", Text("<?php if (!($a < $b)) { b(); } else { a(); }")),
            ("<?php ‸if ($a <=> $b) { a(); } else { b(); }", Text("<?php if (!($a <=> $b)) { b(); } else { a(); }")),
            (
                "<?php ‸if ($a instanceof B) { a(); } else { b(); }",
                Text("<?php if (!$a instanceof B) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!$a instanceof B) { a(); } else { b(); }",
                Text("<?php if ($a instanceof B) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($row = next_row()) { a(); } else { b(); }",
                Text("<?php if (!($row = next_row())) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!$row = next_row()) { a(); } else { b(); }",
                Text("<?php if ($row = next_row()) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a ?? false) { a(); } else { b(); }",
                Text("<?php if (!($a ?? false)) { b(); } else { a(); }"),
            ),
            ("<?php ‸if ($a ?: $b) { a(); } else { b(); }", Text("<?php if (!($a ?: $b)) { b(); } else { a(); }")),
            ("<?php ‸if ($a xor $b) { a(); } else { b(); }", Text("<?php if (!($a xor $b)) { b(); } else { a(); }")),
            ("<?php ‸if (~$a) { a(); } else { b(); }", Text("<?php if (!(~$a)) { b(); } else { a(); }")),
            ("<?php ‸if ((bool) $a) { a(); } else { b(); }", Text("<?php if (!(bool) $a) { b(); } else { a(); }")),
            (
                "<?php ‸if (isset($a['x'], $b)) { a(); } else { b(); }",
                Text("<?php if (!isset($a['x'], $b)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($this->a?->b()[0]) { a(); } else { b(); }",
                Text("<?php if (!$this->a?->b()[0]) { b(); } else { a(); }"),
            ),
            ("<?php ‸if (Foo::$bar) { a(); } else { b(); }", Text("<?php if (!Foo::$bar) { b(); } else { a(); }")),
            (
                "<?php ‸if (\\App\\DEBUG) { a(); } else { b(); }",
                Text("<?php if (!\\App\\DEBUG) { b(); } else { a(); }"),
            ),
            ("<?php ‸if (@f()) { a(); } else { b(); }", Text("<?php if (!(@f())) { b(); } else { a(); }")),
            ("<?php ‸if (($a === $b)) { a(); } else { b(); }", Text("<?php if (($a !== $b)) { b(); } else { a(); }")),
            ("<?php ‸if ($a && !$b) { a(); } else { b(); }", Text("<?php if (!$a || $b) { b(); } else { a(); }")),
            (
                "<?php ‸if ($a || $b || $c) { a(); } else { b(); }",
                Text("<?php if (!$a && !$b && !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a && $b || $c) { a(); } else { b(); }",
                Text("<?php if ((!$a || !$b) && !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a || $b && $c) { a(); } else { b(); }",
                Text("<?php if (!$a && (!$b || !$c)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (($a || $b) && $c) { a(); } else { b(); }",
                Text("<?php if ((!$a && !$b) || !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a and $b or $c) { a(); } else { b(); }",
                Text("<?php if ((!$a or !$b) and !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a && $b OR $c) { a(); } else { b(); }",
                Text("<?php if (!$a || !$b AND !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a || $b and $c) { a(); } else { b(); }",
                Text("<?php if (!$a && !$b or !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a !== null && ($b = $a->f()) !== null) { a(); } else { b(); }",
                Text("<?php if ($a === null || ($b = $a->f()) === null) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a && $b = f()) { a(); } else { b(); }",
                Text("<?php if (!$a || !($b = f())) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!$a == $b && $c) { a(); } else { b(); }",
                Text("<?php if (!$a != $b || !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!($a ?? $b) && $c) { a(); } else { b(); }",
                Text("<?php if (($a ?? $b) || !$c) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a // first\n  && $b # second\n) { a(); } else { b(); }",
                Text("<?php if (!$a // first\n  || !$b # second\n) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!($a // why\n)) { a(); } else { b(); }",
                Text("<?php if (($a // why\n)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!/* why */($a)) { a(); } else { b(); }",
                Text("<?php if (/* why */($a)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a and!isset($b)) { a(); } else { b(); }",
                Text("<?php if (!$a or isset($b)) { b(); } else { a(); }"),
            ),
            ("<?php ‸if ($a OR!\\f()) { a(); } else { b(); }", Text("<?php if (!$a AND \\f()) { b(); } else { a(); }")),
            (
                "<?php if ($a) { x(); } else‸if ($b) { y(); } else { z(); }",
                Text("<?php if ($a) { x(); } elseif (!$b) { z(); } else { y(); }"),
            ),
            (
                "<?php if ($a) { x(); } else ‸if ($b) { y(); } else { z(); }",
                Text("<?php if ($a) { x(); } else if (!$b) { z(); } else { y(); }"),
            ),
            (
                "<?php ‸if ($a): ?>\n<b><?= $a ?></b>\n<?php else: ?>\n<i></i>\n<?php endif; ?>",
                Text("<?php if (!$a): ?>\n<i></i>\n<?php else: ?>\n<b><?= $a ?></b>\n<?php endif; ?>"),
            ),
            ("<?php ‸if ($a): ?>b<?php else:x();endif;", Text("<?php if (!$a):x(); else: ?>b<?php endif;")),
            (
                "<?php ‸if ($a): x(); else: if ($b) y(); else z(); endif;",
                Text("<?php if (!$a): if ($b) y(); else z(); else: x(); endif;"),
            ),
            (
                "<?php ‸if ($a)\n    return 1;\nelse\n    throw new E();",
                Text("<?php if (!$a)\n    throw new E();\nelse\n    return 1;"),
            ),
            ("<?php ‸if ($a)$b();else$c();", Text("<?php if (!$a)$c();else $b();")),
            ("<?php ‸if ($a)été();else$b();", Text("<?php if (!$a)$b();else été();")),
            ("<?php ‸if ($a) { x(); }", Absent),
            ("<?php ‸if ($a) { x(); } elseif ($b) { y(); } else { z(); }", Absent),
            ("<?php ‸if ($a) { x(); } else if ($b) { y(); } else { z(); }", Absent),
            ("<?php ‸if ($a) x(); else { y(); }", Absent),
            ("<?php ‸if ($a) x(); else foreach ($b as $c) if ($c) y();", Absent),
            ("<?php ‸if ($a) echo 1; else echo 2 ?>", Absent),
            ("<?php ‸if ($a): x(); else: if ($b) { y(); } endif;", Absent),
            ("<?php ‸if ($a): x(); else: foreach ($b as $c) if ($c) y(); endif;", Absent),
            ("<?php ‸if ($a): x(); else: if ($b) y(); else if ($c) z(); endif;", Absent),
            ("<?php ‸if ($a) { x(); } // cached\nelse { y(); }", Absent),
            ("<?php ‸if ($a) // cached\n{ x(); } else { y(); }", Absent),
            ("<?php ‸if ($a) return 1; else return 2; # computed", Absent),
            ("<?php ‸if ($a): x(); else: y(); // computed\nendif;", Absent),
            ("<?php ‸if ($a): x(); else:\n  y();\n  // about y\nendif;", Absent),
            ("<?php ‸if ($a): x(); else:\n  /* nothing to do */\nendif;", Absent),
            ("<?php i‸f ($a) {} else {}", Contains("")),
            ("<?php if ($a‸) {} else {}", Contains("")),
            ("<?php if ($a)‸ {} else {}", Contains("")),
            ("<?php if ($a)‸{} else {}", Contains("")),
            ("<?php if ($a) {‸} else {}", Absent),
            ("<?php if ($a) {} el‸se {}", Absent),
            ("<?php if ($a) { x‸(); } else {}", Absent),
            ("<?php if (f(function () { return 1‸; })) {} else {}", Absent),
            ("<?php if ($a): x‸(); else: endif;", Absent),
            ("<?php ‸if ($a {} else {}", Absent),
            ("<?php ‸if () {} else {}", Absent),
            ("<?php ‸if ($a &&) {} else {}", Absent),
            ("<?php ‸if ($a) {} else {", Absent),
            ("<?php ‸if (@$a && $b) { a(); } else { b(); }", Text("<?php if (!(@$a) || !$b) { b(); } else { a(); }")),
            (
                "<?php ‸if (new A && $b) { a(); } else { b(); }",
                Text("<?php if (!(new A) || !$b) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a || clone $b && $c) { a(); } else { b(); }",
                Text("<?php if (!$a && (!(clone $b) || !$c)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if (!@$a['x'] || $b) { a(); } else { b(); }",
                Text("<?php if (@$a['x'] && !$b) { b(); } else { a(); }"),
            ),
            ("<?php ‸if (!print $a and $b) { a(); } else { b(); }", Absent),
            ("<?php ‸if (!yield $a OR $b) { a(); } else { b(); }", Absent),
            (
                "<?php ‸if (yield $k => $a === $b) { a(); } else { b(); }",
                Text("<?php if (!(yield $k => $a === $b)) { b(); } else { a(); }"),
            ),
            ("<?php ‸if (!yield $k => $a && $b) { a(); } else { b(); }", Absent),
            (
                "<?php ‸if (yield $a and $b) { a(); } else { b(); }",
                Text("<?php if (!(yield $a and $b)) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ((yield $a) && $b) { a(); } else { b(); }",
                Text("<?php if (!(yield $a) || !$b) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ((@$a) && new A()) { a(); } else { b(); }",
                Text("<?php if (!(@$a) || !(new A())) { b(); } else { a(); }"),
            ),
            (
                "<?php ‸if ($a) { Foo::list(); f(default: 1); } else { y(); }",
                Text("<?php if (!$a) { y(); } else { Foo::list(); f(default: 1); }"),
            ),
        ],
    );
}

#[test]
fn a_project_on_an_older_php_is_not_offered_newer_syntax() {
    let titles = |marked: &str, level| -> Vec<String> {
        at_caret(marked, Some(level)).1.into_iter().map(|i| i.title.into_owned()).collect()
    };
    let closure = "<?php $f = ‸function ($x) { return $x; };";
    assert_eq!(titles(closure, "7.4"), ["Convert closure to arrow function"]);
    assert!(titles(closure, "7.3").is_empty());
    let class = "<?php class A { private int $x‸; function __construct(int $x) { $this->x = $x; } }";
    assert_eq!(titles(class, "8.0"), ["Convert to promoted property"]);
    assert!(titles(class, "7.4").is_empty());
}
