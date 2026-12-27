<?php
// Parts of built-in classes: PropertyHookType, Stringable types, ArrayObject's __serialize, SplObjectStorage's seek.
function show($f) { try { $f(); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; } }

var_dump(PropertyHookType::cases(), PropertyHookType::from('get'), PropertyHookType::tryFrom('no'));
show(fn() => PropertyHookType::from('no'));
var_dump((new ReflectionEnum('PropertyHookType'))->getBackingType()->getName(), PropertyHookType::Get instanceof BackedEnum);
class H { public $plain = 1; public $both { get => 1; set => $value; } public $one { get => 2; } static $st = 3; private $priv { get => 5; } }
foreach (['plain', 'both', 'one', 'st', 'priv'] as $n) {
    $p = new ReflectionProperty('H', $n);
    foreach (PropertyHookType::cases() as $t) { echo $n, ' ', $t->value, ' ', json_encode($p->hasHook($t)), ' ', $p->getHook($t)?->getName() ?? 'null', "\n"; }
}
$dyn = new H; @$dyn->extra = 1; $p = new ReflectionProperty($dyn, 'extra'); var_dump($p->hasHook(PropertyHookType::Get), $p->getHook(PropertyHookType::Set));

foreach (['ReflectionType', 'ReflectionNamedType', 'ReflectionUnionType', 'ReflectionIntersectionType', 'SplObjectStorage', 'ArrayObject', 'ArrayIterator', 'PropertyHookType'] as $c) { $i = class_implements($c); sort($i); echo $c, ': ', implode(' ', $i), "\n"; }
$t = (new ReflectionFunction(fn(int $a) => 1))->getParameters()[0]->getType(); var_dump($t instanceof Stringable, "$t");

class K extends ArrayObject { public $a = 1; protected $b = 2; private $c = 3; }
class I extends ArrayIterator {}
$k = new K([1, 'x' => 2], ArrayObject::ARRAY_AS_PROPS, 'I');
$plain = new ArrayObject([3, 4]); $it = new ArrayIterator(['q' => 1], 1);
foreach ([$k, $plain, $it] as $o) { var_dump($o->__serialize()); $s = serialize($o); echo str_replace("\0", '~', $s), "\n"; $u = unserialize($s); var_dump($u == $o, $u->__serialize() == $o->__serialize()); }
var_dump($k->__debugInfo(), $plain->__debugInfo(), $it->__debugInfo());
var_dump(unserialize(serialize($k))->getIteratorClass());
foreach ([[], [0, [], []], ['a', [], []], [0, [], 1], [0, 5, []], [0, [], [], 5], [0, [], [], 'Nope'], [0, [], [], 'stdClass'], [2, [7], ['dyn' => 1], 'I'], [1 << 24, null, []], [0, [], [], null]] as $d) {
    foreach (['ArrayObject', 'ArrayIterator'] as $c) { echo $c, ' ', json_encode($d), "\n"; show(function () use ($d, $c) { $o = new $c([9]); $o->__unserialize($d); var_dump($o, $o->getFlags()); if ($c == 'ArrayObject') var_dump($o->getIteratorClass()); }); }
}
class Own extends ArrayObject { public function __serialize(): array { return ['mine' => parent::__serialize()]; } public function __unserialize(array $d): void { parent::__unserialize($d['mine']); } }
$o = new Own(['z' => 1]); echo $s = serialize($o), "\n"; var_dump(unserialize($s));
foreach (['ArrayObject', 'ArrayIterator'] as $c) foreach (['__serialize', '__unserialize', '__debugInfo'] as $m) echo $c, '::', $m, ' ', json_encode(method_exists($c, $m)), "\n";

$st = new SplObjectStorage; $all = [];
foreach (['a', 'b', 'c', 'd', 'e'] as $i => $n) { $all[$n] = (object)['n' => $n]; $st[$all[$n]] = $i; }
$at = function ($n) use ($st) { show(function () use ($st, $n) { $st->seek($n); echo "seek $n: ", $st->key(), ' ', $st->valid() ? $st->current()->n : '-', ' ', json_encode($st->getInfo()), "\n"; }); };
foreach ([-1, 5, 0, 2, 1, 4, 3, 3, 0, PHP_INT_MAX] as $n) $at($n);
unset($st[$all['b']], $st[$all['d']]);
foreach ([0, 1, 2, 3, 1] as $n) $at($n);
$st->next(); echo $st->key(), $st->current()->n, "\n"; $st->next(); $at(1); echo $st->key(), "\n";
show(fn() => (new SplObjectStorage)->seek(0));
foreach (new LimitIterator($st, 1, 1) as $k => $v) echo $k, $v->n, "\n";

// Members keep the class that declares them, what they share, and their types.
class P1 extends ArrayObject { private $x = 1; function a() { return $this->x; } function setA($v) { $this->x = $v; } }
class P2 extends P1 { private $x = 2; function b() { return $this->x; } }
class O1 extends SplObjectStorage { private $x = 1; public $p; public $q; function a() { return $this->x; } function setA($v) { $this->x = $v; } }
class O2 extends O1 { private $x = 2; function b() { return $this->x; } }
class L1 extends SplQueue { private $x = 1; public $p; public $q; function a() { return $this->x; } function setA($v) { $this->x = $v; } }
class L2 extends L1 { private $x = 2; function b() { return $this->x; } }
foreach (['P2', 'O2', 'L2'] as $c) {
    $o = new $c; $o->setA(7); @$o->p = 1; @$o->q = &$o->p;
    $s = serialize($o); echo str_replace("\0", '~', $s), "\n";
    $u = @unserialize($s); echo $c, ' ', $u->a(), ' ', $u->b(); $u->p = 5; echo ' ', $u->q;
    $u = new $c; @$u->__unserialize($o->__serialize()); echo ' ', $u->a(), ' ', $u->b(); $u->p = 5; echo ' ', $u->q, ' ', $o->q, "\n";
}
class Typed extends ArrayObject { public int $i = 1; public ?float $f = null; }
class TypedStorage extends SplObjectStorage { public int $i = 1; public ?float $f = null; }
foreach (['Typed', 'TypedStorage'] as $c) foreach ([['i' => 3, 'f' => 2], ['i' => 'x'], ['i' => '4'], ['f' => []]] as $m) {
    show(function () use ($c, $m) { $o = new $c; $o->__unserialize($c === 'Typed' ? [0, [], $m, null] : [[], $m]); var_dump($o->i, $o->f); });
}

// Hooks of an abstract property and an inherited one, and what is no PropertyHookType.
abstract class Ab { abstract public int $z { get; set; } } class Child extends H {} class Over extends H { public $one { get => 3; } }
foreach ([['Ab', 'z'], ['Child', 'one'], ['Over', 'one'], ['Child', 'both']] as [$c, $n]) {
    $p = new ReflectionProperty($c, $n); $g = $p->getHook(PropertyHookType::Get);
    echo $c, ' ', $p->class, ' ', $g->class, ' ', $g->getName(), ' ', json_encode([$p->hasHook(PropertyHookType::Get), $p->hasHook(PropertyHookType::Set), $g->isAbstract()]), "\n";
}
enum Other: string { case Get = 'get'; }
foreach (['get', null, Other::Get, new H] as $not) foreach (['hasHook', 'getHook'] as $m) show(fn() => (new ReflectionProperty('H', 'one'))->$m($not));

// An object that is a member of itself, a clone's own members, and a member of the wrong type in the serialized form.
class Self1 extends ArrayObject { private $x = 1; protected int $t = 3; public ?Self1 $n = null; function set($v) { $this->x = $v; } function all() { return [$this->x, $this->t]; } }
class Self2 extends Self1 { private $x = 2; }
$o = new Self2([1]); $o->n = $o; $o->set(8); $u = unserialize($s = serialize($o)); var_dump($u->n === $u, $u->all(), serialize($u) === $s);
$c = clone $o; $c[] = 2; $c->set(9); echo json_encode([count($o), $o->all(), count($c), $c->all()]), "\n";
show(fn() => unserialize(str_replace('i:3;', 's:1:"z";', serialize(new Self2))));
$st = new SplObjectStorage; $st[$k = new stdClass] = 'd'; @$st->p = 1; @$st->q = &$st->p; $u = @unserialize(serialize($st)); $u->p = 5; $u->rewind(); echo json_encode([$u->q, $u->current(), $u->getInfo(), count($u)]), "\n";
