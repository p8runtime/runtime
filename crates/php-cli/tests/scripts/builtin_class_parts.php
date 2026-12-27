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
