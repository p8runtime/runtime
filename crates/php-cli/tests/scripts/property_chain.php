<?php
// `$a->b->c`, `$this->a->b->c`: a property read off a property, each site
// run several times (its caches answer from the second on) and then given
// an object they do not answer for: every way either read can do more than
// copy a value, in the order the two reads do it.

class Leaf {
    public $c = "leaf";
    public $n = 7;
    public $list = [1, 2];
    public ?Leaf $next = null;
    public int $typed;
    protected $hidden = "hidden";
    public function __construct($c = "leaf") { $this->c = $c; }
}
class Gone extends Leaf {
    public function __destruct() { echo "[gone {$this->c}]"; }
}
class Hooked {
    public $c { get { echo "[get c]"; return "hooked"; } }
}
class Magic {
    private $c = "private";
    public function __get($name) { echo "[__get $name]"; return $name === "b" ? new Leaf("made") : "magic $name"; }
}
class Quiet {
    public function __isset($name) { echo "[__isset $name]"; return $name === "c"; }
    public function __get($name) { echo "[__get $name]"; return "quiet $name"; }
}
class Holder {
    public $b;
    public $self;
    private $own;
    public $name = "holder";
    public function __construct($b) { $this->b = $b; $this->self = $this; $this->own = $b; }
    public function chain() { return $this->b->c; }
    public function typed() { return $this->b->typed; }
    public function deep() { return $this->b->next->c; }
    public function deeper() { return $this->b->next->next->c; }
    public function own() { return $this->own->c; }
    public function self() { return $this->self->self->self->name; }
    public function same() { return $this->self->self; }
    public function hidden() { return $this->b->hidden; }
    public function compare($v) { return $this->b->c === $v ? "same" : "other"; }
    public function set($b) { $this->b = $b; return $this; }
}
class HookedHolder {
    public $b { get { echo "[get b]"; return new Leaf("from hook"); } }
}

set_error_handler(function ($no, $message, $file, $line) { echo "[$message, line $line]"; return true; });

function show($label, $read) {
    echo $label, ": ";
    try {
        echo json_encode($read()), "\n";
    } catch (Throwable $e) {
        echo get_class($e), " ", $e->getMessage(), ", line ", $e->getLine(), "\n";
    }
}
function chain($o) { return $o->b->c; }
function other($o) { $x = $o->b->list; $y = $o->b->n; return [$y, $x, $o->b->n + $y, isset($o->b->c)]; }
function quiet($o) { return $o->b->c ?? "nothing"; }
function nullsafe($o) { return $o?->b?->c; }

$leaf = new Leaf;
$holder = new Holder($leaf);
for ($i = 0; $i < 3; $i++) {
    show("plain", fn() => [chain($holder), other($holder), quiet($holder), nullsafe($holder)]);
    show("this", fn() => [$holder->chain(), $holder->own(), $holder->compare("leaf")]);
    show("itself", fn() => [$holder->self(), $holder->same() === $holder, $holder->self->self->name]);
    show("uninitialised", fn() => $holder->typed());
    show("protected", fn() => $holder->hidden());
}
$leaf->next = new Leaf("next");
$leaf->next->next = new Leaf("last");
for ($i = 0; $i < 3; $i++) {
    show("deep", fn() => [$holder->deep(), $holder->deeper(), $holder->b->next->next->n]);
}

// The same sites, with something else there.
$others = [
    "another class" => new Holder(new Gone("g")),
    "null" => new Holder(null),
    "an int" => new Holder(5),
    "an array" => new Holder(["c" => 1]),
    "a hook" => new Holder(new Hooked),
    "__get" => new Holder(new Magic),
    "__isset" => new Holder(new Quiet),
    "no such property" => new Holder(new stdClass),
    "a dynamic property" => new Holder((object) ["c" => "dynamic"]),
    "a hooked holder" => new HookedHolder,
    "a magic holder" => new Magic,
];
foreach ($others as $label => $o) {
    for ($i = 0; $i < 2; $i++) {
        show($label, fn() => chain($o));
        show("$label, quiet", fn() => quiet($o));
        if ($o instanceof Holder) {
            show("$label, this", fn() => $o->chain());
        }
    }
}
show("null itself", fn() => chain(null));
show("undefined variable", function () { return $nothing->b->c; });

// The same closure's code in a scope that may read them, then in one that
// may not: the first property, then the second.
$own = static fn($o) => $o->own->c;
$secret = static fn($o) => $o->b->hidden;
foreach ([[$own, Holder::class], [$secret, Leaf::class]] as [$read, $class]) {
    foreach ([$class, $class, Magic::class, $class] as $scope) {
        $in = Closure::bind($read, null, $scope);
        for ($i = 0; $i < 2; $i++) {
            show("read in $scope", fn() => $in($holder));
        }
    }
}

// Unset, either of them; a reference in either slot.
$o = new Holder(new Leaf("unset"));
unset($o->b->c);
show("second unset", fn() => [chain($o), $o->chain(), quiet($o)]);
unset($o->b);
show("first unset", fn() => [quiet($o), chain($o)]);
$o = new Holder(new Leaf("referred"));
$r = &$o->b;
$s = &$o->b->c;
$s = "through";
show("references", fn() => [chain($o), $o->chain()]);
$r = new Leaf("changed");
show("reference changed", fn() => [chain($o), $o->chain()]);

// Lazy objects: read off one, and through one.
$class = new ReflectionClass(Leaf::class);
$lazy = fn($c) => $class->newLazyGhost(function ($o) use ($c) { echo "[init $c]"; $o->__construct($c); });
$proxy = fn($c) => $class->newLazyProxy(function () use ($c) { echo "[proxy $c]"; return new Leaf($c); });
foreach (["ghost" => $lazy, "proxy" => $proxy] as $label => $make) {
    $o = new Holder($make("lazy"));
    show($label, fn() => [chain($o), chain($o), $o->chain()]);
}
$o = (new ReflectionClass(Holder::class))->newLazyGhost(function ($o) { echo "[init holder]"; $o->__construct(new Leaf("in lazy")); });
show("lazy holder", fn() => [chain($o), chain($o)]);

// The same for a holder: lazy, initialized, and with a property that was
// set, or left as declared, without initializing it.
$class = new ReflectionClass(Holder::class);
foreach (["newLazyGhost", "newLazyProxy"] as $make) {
    $init = function ($o) use ($make) {
        echo "[$make]";
        if ($make === "newLazyProxy") { return new Holder(new Leaf("from the factory")); }
        $o->__construct(new Leaf("from the initializer"));
    };
    $o = $class->$make($init);
    show("a holder, $make", fn() => [chain($o), chain($o), $o->chain(), $o->own()]);
    $o = $class->$make($init);
    $class->getProperty("b")->setRawValueWithoutLazyInitialization($o, new Leaf("set raw"));
    show("set before", fn() => [chain($o), $o->chain(), chain($o)]);
    show("then initialized", fn() => [$o->own(), chain($o), $o->chain(), $o->self()]);
    $o = $class->$make($init);
    $class->getProperty("b")->skipLazyInitialization($o);
    show("skipped", fn() => [chain($o), $o->chain()]);
    $class->resetAsLazyGhost($h = new Holder(new Leaf("before the reset")), function ($o) { echo "[reset]"; $o->__construct(new Leaf("reset")); });
    show("reset", fn() => [chain($h), $h->chain()]);
}

// The object between them goes: its last handle is the read's own, or a
// destructor changes what is read next.
class Maker {
    public function __get($name) { echo "[make]"; return new Gone("temporary"); }
}
$maker = new Maker;
for ($i = 0; $i < 3; $i++) {
    show("destroyed after the read", fn() => chain($maker));
}
function fresh() { return new Holder(new Gone("fresh")); }
for ($i = 0; $i < 3; $i++) {
    show("a holder made for it", function () { $c = fresh()->b->c; echo "[read]"; return $c; });
}
class Swap {
    public function __construct(public $holder, public $to) {}
    public function __destruct() { echo "[swap]"; $this->holder->b = $this->to; }
}
function swapped($holder) {
    $got = [];
    for ($i = 0; $i < 3; $i++) {
        $x = new Swap($holder, new Leaf("swapped $i"));
        $x = $holder->b->c;
        $got[] = $x;
        $got[] = $holder->b->c;
    }
    return $got;
}
show("a destructor at the write", fn() => swapped(new Holder(new Leaf("before"))));

// The object between them, or the one read last, goes at the read or right
// after: its destructor prints, writes the property being read, or throws.
class Last {
    public $n = "n";
    public function __construct(public $c, public $does = null) {}
    public function __destruct() { echo "[last {$this->c}]"; if ($this->does) { ($this->does)(); } }
}
class Bare { public $b; }
function own_variable($o) { $o = $o->b->c; echo "[read]"; return $o; }
function own_reference(&$o) { $o = $o->b->c; echo "[read]"; return $o; }
function middle_made($make, $c) { $x = $make($c)->b->c; echo "[read]"; return $x; }
$made = function ($c, $does = null) { $h = new Bare; $h->b = new Last($c, $does); return $h; };
$throws = function () { throw new Error("from the destructor"); };
for ($i = 0; $i < 3; $i++) {
    show("into its own variable", fn() => own_variable($made("mine")));
    show("into it by reference", function () use ($made) { $h = $made("referred"); return own_reference($h); });
    show("destroyed at the read", fn() => middle_made($made, "only here"));
    show("thrown at the read", fn() => middle_made(fn($c) => $made($c, $throws), "thrown"));
    $kept = $made("kept", function () use (&$kept) { $kept->b = new Leaf("written"); });
    show("written at the end", function () use ($kept) { $kept->b = $kept->b->c; $x = $kept->b->c; echo "[read]"; return $x; });
    $slot = new Last("in a reference", fn() => print("[slot]"));
    $o = new Bare;
    $o->b = &$slot;
    show("through a reference", function () use ($o, &$slot) { $x = $o->b->c; $slot = null; echo "[read]"; return [$x, $o->b?->c]; });
}
// A function with too many temporaries for each to be freed where it is
// last read keeps what one held until it is written again: here the object
// the test read, whose last handle that is, until the next read of two.
function many($o, $plain, $n) {
    $n = max(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33,
        34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, $n);
    if ($o->b->c) {
        $o = $plain;
    }
    $n = $o->b->n;
    echo "[after]";
    return $n;
}
for ($i = 0; $i < 3; $i++) {
    foreach (["held by a temporary" => null, "thrown from a temporary" => $throws] as $label => $does) {
        show($label, function () use ($does) {
            $plain = new Bare;
            $plain->b = new Leaf;
            $o = new Bare;
            $o->b = new Leaf(new Last("late", $does));
            $o = [$o];
            return many(array_pop($o), $plain, 1);
        });
    }
}

// A lazy object whose first initialization wrote its properties and then
// failed: still lazy, so each read of one runs the initializer again.
function lazy($kind) {
    $runs = 0;
    $init = function ($o) use (&$runs) {
        $o->b = new Leaf("written, then failed");
        throw new Exception("initializer " . ++$runs);
    };
    $class = new ReflectionClass(Bare::class);
    $o = $kind == "proxy" ? $class->newLazyProxy($init) : $class->newLazyGhost($init);
    try { $class->initializeLazyObject($o); } catch (Exception) {}
    return $o;
}
$bare = new Bare;
$bare->b = new Leaf("bare");
chain($bare);
foreach (["proxy", "ghost"] as $kind) {
    show("lazy $kind, a pair", fn() => chain(lazy($kind)));
    show("lazy $kind, one read each", function () use ($kind) { $b = lazy($kind)->b; return $b->c; });
}

// A copy read out is the reader's own.
$o = new Holder(new Leaf([1, 2]));
$copy = chain($o);
$copy[] = 3;
show("a copy", fn() => [$copy, chain($o)]);

// Reads in a loop that jumps between them.
function loop($o, $n) {
    $out = "";
    for ($i = 0; $i < $n; $i++) {
        $out .= ($i % 2 ? $o->b : $o->self->b)->c . ($o->b->n > $i ? "+" : "-");
    }
    return $out;
}
show("branches", fn() => loop($holder, 9));
function yields($o) { while (true) { $o->b->c = yield $o->b->c . $o->self->name; } }
$g = yields(new Holder(new Leaf("first")));
show("a generator", fn() => [$g->current(), $g->send("second"), $g->send("third")]);
echo "done\n";
