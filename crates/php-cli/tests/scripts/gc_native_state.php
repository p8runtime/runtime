<?php
// Cycles through what a builtin class keeps beside its properties. For each
// kind of state: an object whose ->h keeps it. While ->h is in use, nothing
// goes; once only the cycle is left, all of it does.
class Node { public $h; public $name = 'node'; public $more; function __construct(...$given) { $this->more = $given ?: null; } function method() { return $this->name; } }
class Dtor extends Node { function __destruct() { echo "    destructed {$this->name}\n"; } }

// (What PHP counts of a generator or a fiber depends on what its own
// destruction freed first: not shown for those.)
function check(string $name, callable $make, bool $count = true): void {
    $o = new Node;
    $make($o);
    $weak = WeakReference::create($o);
    $h = $o->h;
    unset($o);
    gc_collect_cycles();
    $kept = $weak->get()?->name ?? 'GONE';
    unset($h);
    $n = gc_collect_cycles();
    echo str_pad($name, 34), ' in use: ', $kept, ', then ', $weak->get() === null ? 'freed' : 'KEPT', $count ? " ($n)" : '', "\n";
}

echo "closures\n";
check('captured by value', function ($o) { $o->h = static function () use ($o) { return $o; }; });
check('captured by reference', function ($o) { $o->h = static function () use (&$o) { return $o; }; });
check('captured in an array', function ($o) { $a = ['x' => [$o]]; $o->h = static fn() => $a; });
check('arrow function', function ($o) { $o->h = static fn() => $o; });
check('bound $this', function ($o) { $o->h = (function () { return $this; })->bindTo($o); });
check('first-class callable', function ($o) { $o->h = $o->method(...); });
check('partial application', function ($o) { $f = static fn($a, $b) => $a; $o->h = $f($o, ?); }, false);
check('a clone of the closure', function ($o) { $f = static fn() => $o; $o->h = [$f, clone $f]; });
check('two closures, each in the other', function ($o) {
    $a = static function () use (&$b, $o) {};
    $b = static function () use (&$a) {};
    $o->h = $a;
});

echo "generators\n";
function pass($x, ...$rest) { yield 1; yield 2; }
function named($o) { ${'made ' . 'here'} = $o; $o = null; yield 1; }
check('not started', function ($o) { $o->h = pass($o); }, false);
check('suspended, a variable', function ($o) { $o->h = pass($o); $o->h->current(); }, false);
check('an extra argument', function ($o) { $o->h = pass(1, 2, $o); $o->h->current(); }, false);
check('a variable named at run time', function ($o) { $o->h = named($o); $o->h->current(); }, false);
check('its value', function ($o) { $o->h = (static function () { yield yield; })(); $o->h->send($o); }, false);
check('its key', function ($o) { $o->h = (static function () { $k = yield; yield $k => 1; })(); $o->h->send($o); }, false);
check('its return value', function ($o) { $o->h = (static function () { return yield; })(); $o->h->current(); $o->h->send($o); }, false);
check('$this', function ($o) { $o->h = (function () { yield 1; })->call($o); $o->h->current(); }, false);
check('its closure', function ($o) { $f = static function () use ($o) { yield 1; }; $o->h = $f(); }, false);
check('yield from an array', function ($o) { $o->h = (static function ($a) { yield from $a; })([1, $o]); $o->h->current(); }, false);
check('yield from a generator', function ($o) { $o->h = (static function ($g) { yield from $g; })(pass($o)); $o->h->current(); }, false);
check('yield from an iterator', function ($o) { $o->h = (static function ($i) { yield from $i; })(new ArrayIterator([1, $o])); $o->h->current(); }, false);
$g = (static function ($o) { $in = yield 1; echo '    sent on: ', $o->name, ' ', $in, "\n"; yield 2; })(new Node);
$g->current();
gc_collect_cycles();
$g->send('x');

echo "fibers\n";
check('not started', function ($o) { $o->h = new Fiber(static function () use ($o) {}); }, false);
check('suspended', function ($o) { $o->h = new Fiber(static function ($x) { Fiber::suspend(); }); $o->h->start($o); }, false);
check('suspended, a variable of a call', function ($o) {
    $o->h = new Fiber(static function ($x) { (static function ($y) { Fiber::suspend(); })($x); });
    $o->h->start($o);
}, false);
check('finished, its return value', function ($o) { $o->h = new Fiber(static fn($x) => $x); $o->h->start($o); }, false);
$f = new Fiber(function ($o) { $in = Fiber::suspend(); echo '    resumed: ', $o->name, ' ', $in, "\n"; });
$f->start(new Node);
gc_collect_cycles();
$f->resume('x');
$f = new Fiber(function ($o) { gc_collect_cycles(); echo '    collected inside: ', $o->name, "\n"; });
$f->start(new Node);
$o = new Node;
$o->h = new Fiber(static function () use ($o) { try { Fiber::suspend(); } finally { echo "    finally\n"; } });
$o->h->start();
unset($o);
gc_collect_cycles();
echo "    collected\n";

echo "others\n";
check('ReflectionFunction', function ($o) { $o->h = new ReflectionFunction(static fn() => $o); });
$key = new stdClass;
check('WeakMap', function ($o) use ($key) { $o->h = new WeakMap; $o->h[$key] = $o; });
check('WeakMap, cloned', function ($o) use ($key) { $m = new WeakMap; $m[$key] = $o; $o->h = clone $m; });
// (PHP does not look in this iterator, so the cycle is beside it.)
$m = new WeakMap;
$m[$key] = new Node;
$i = $m->getIterator();
unset($m);
$o = new Node;
$o->h = [$o, $i];
unset($o);
echo '    ', gc_collect_cycles(), ' beside an iterator of a WeakMap, which has its ', $i->current()->name, "\n";
check('XMLParser, a handler', function ($o) {
    $o->h = xml_parser_create();
    xml_set_element_handler($o->h, static fn() => $o, null);
});
check('XMLParser, its object', function ($o) {
    $o->h = xml_parser_create();
    @xml_set_object($o->h, $o);
});
check('SimpleXMLIterator', function ($o) {
    $i = new SimpleXMLIterator('<a><b/></a>');
    $i->rewind();
    $o->h = [$i, $i->current(), $o];
}, false);
check('XMLWriter to a stream', function ($o) {
    $w = XMLWriter::toStream(fopen('php://output', 'w'));
    $w->writeElement('written', 'when it went');
    $o->h = [$w, $o];
}, false);
echo "\n";

echo "streams\n";
class Wrapper {
    public $context; public $h; public $me;
    function stream_open() { return true; }
    function stream_eof() { return true; }
    function stream_write($d) { return strlen($d); }
    function stream_flush() { echo "    flushed\n"; return true; }
    function stream_close() { echo '    closed, ', $this->me === $this ? 'whole' : 'emptied', "\n"; }
    function __destruct() { echo "    wrapper gone\n"; }
}
stream_wrapper_register('wrapped', 'Wrapper');
function stream(bool $itself): void {
    $o = new Node;
    $o->more = $o;
    $o->h = fopen('wrapped://x', 'w');
    fwrite($o->h, 'x');
    $w = stream_get_meta_data($o->h)['wrapper_data'];
    $w->me = $w;
    if ($itself) $w->h = $o->h;
}
// The stream closes when the object that has it goes; its wrapper is then
// garbage of its own, unless it keeps the stream.
stream(false);
echo gc_collect_cycles(), " and the stream\n";
echo gc_collect_cycles(), " wrapper\n";
stream(true);
echo gc_collect_cycles(), ", the wrapper keeps the stream\n";

echo "PDO\n";
class Statement extends PDOStatement { protected function __construct(public $given) {} }
$db = fn() => new PDO('sqlite::memory:');
check('a parameter', function ($o) use ($db) { $o->h = $db()->prepare('SELECT ?'); $o->h->bindValue(1, $o, PDO::PARAM_LOB); }, false);
check('a parameter by reference', function ($o) use ($db) { $o->h = $db()->prepare('SELECT ?'); $o->h->bindParam(1, $o, PDO::PARAM_LOB); }, false);
check('a column', function ($o) use ($db) { $o->h = $db()->prepare('SELECT 1 AS a'); $o->h->bindColumn(1, $o->more); $o->more = $o; }, false);
check('FETCH_INTO', function ($o) use ($db) { $o->h = $db()->query('SELECT 1 AS more'); $o->h->setFetchMode(PDO::FETCH_INTO, $o); }, false);
check('FETCH_CLASS, an argument', function ($o) use ($db) { $o->h = $db()->query('SELECT 1 AS name'); $o->h->setFetchMode(PDO::FETCH_CLASS, 'Node', [$o]); }, false);
check('a statement class, an argument', function ($o) use ($db) { $o->h = $db(); $o->h->setAttribute(PDO::ATTR_STATEMENT_CLASS, ['Statement', [$o]]); });
check('a connection two statements share', function ($o) use ($db) {
    $d = $db();
    $d->setAttribute(PDO::ATTR_STATEMENT_CLASS, ['Statement', [$o]]);
    $o->h = [$d->query('SELECT 1'), $d->query('SELECT 2')];
}, false);
// (Nor does PHP look in this one.)
$s = $db()->query('SELECT 1 AS name UNION SELECT 2');
$s->setFetchMode(PDO::FETCH_CLASS, 'Node', [new Node]);
$i = $s->getIterator();
$i->rewind();
unset($s);
$o = new Node;
$o->h = [$o, $i];
unset($o);
echo '    ', gc_collect_cycles(), ' beside an iterator of a statement, which has ', $i->current()->name, ' given a ', $i->current()->more[0]->name, "\n";

echo "destructors\n";
$o = new Dtor;
$o->h = static fn() => $o;
unset($o);
echo "before\n";
gc_collect_cycles();
echo "after\n";
$saved = null;
class Saves extends Node { function __destruct() { global $saved; $saved = $this->h; } }
$o = new Saves;
$o->h = function () use ($o) { return $o->name; };
unset($o);
gc_collect_cycles();
echo 'kept by its destructor: ', $saved(), "\n";
