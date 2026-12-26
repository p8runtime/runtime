<?php
// Whose a function's static variables are: each class that uses a trait has its own, a class that inherits a
// method shares its parent's, each closure object has its own, and a copy starts from the original's values.
trait T {
    static function up() { static $calls = 0; return ++$calls; }
    function inst() { static $n = 10; return ++$n; }
    function make() { return function () { static $c = 0; return ++$c; }; }
    static function aliased() { static $x = 0; return ++$x; }
}
trait U { use T; }
class A { use T { aliased as other; aliased as protected hidden; } static function viaHidden() { return static::hidden(); } }
class B { use T; }
class C extends A {}
class D extends A { use T; }
class E1 { use U; }
echo 'traits ', A::up(), A::up(), B::up(), C::up(), D::up(), E1::up(), ' ', T::up(), T::up(), A::up(), "\n";
echo 'instances ', (new A)->inst(), ' ', (new A)->inst(), ' ', (new B)->inst(), ' ', (new C)->inst(), "\n";
echo 'aliases ', A::aliased(), A::aliased(), A::other(), A::viaHidden(), A::other(), B::aliased(), "\n";
class P { static function f() { static $n = 0; return ++$n; } function g() { static $n = 0; return ++$n; } }
class Q extends P {}
class R extends P { static function f() { return parent::f() + 100; } }
echo 'inherited ', P::f(), Q::f(), P::f(), R::f(), ' ', (new P)->g(), (new Q)->g(), "\n";
$make = function () { return function () { static $n = 0; return ++$n; }; };
$x = $make(); $y = $make(); echo 'closures ', $x(), $x(), $y(), $x(), "\n";
$z = clone $x; echo 'cloned ', $z(), $z(), $x(), "\n";
$w = Closure::bind($x, null, A::class); echo 'bound ', $w(), $x(), $w(), "\n";
$v = $x->bindTo(new A); echo 'bindTo ', $v(), $x(), ' call ', $x->call(new A), $x(), "\n";
for ($i = 0; $i < 3; $i++) { $f = function () { static $n = 0; return ++$n; }; echo $f(), $f(), ' '; } echo "loop\n";
for ($i = 0; $i < 3; $i++) { $f = fn() => (function () { static $n = 0; return ++$n; })(); echo $f(), $f(), ' '; } echo "arrow\n";
function counter() { static $n = 0; return ++$n; }
$c = counter(...); $d = counter(...); echo 'first class ', counter(), $c(), $d(), counter(), $c(), $d(), "\n";
$c = Closure::fromCallable('counter'); echo 'fromCallable ', $c(), counter(), $c(), "\n";
$m = A::up(...); $n = [new A, 'inst'](...); echo 'method closures ', $m(), A::up(), $m(), ' ', $n(), ' ', (new A)->inst(), ' ', $n(), "\n";
$a = new A; $k = $a->make(); $l = $a->make(); echo 'made ', $k(), $k(), $l(), "\n";
function &ref() { static $r = [1]; return $r; }
$r = &ref(); $r[] = 2; echo 'by reference ', json_encode(ref()), "\n";
function init($v) { static $s = strlen('abc') + 0; static $o = new ArrayObject([1]); $s += $v; $o[] = $v; return $s . count($o); }
echo 'initialised once ', init(1), ' ', init(2), "\n";
function gen() { static $n = 0; yield ++$n; yield ++$n; }
foreach (gen() as $g) echo $g; foreach (gen() as $g) echo $g; echo " generators\n";
function rec($d) { static $n = 0; $n++; if ($d) rec($d - 1); return $n; } echo 'recursion ', rec(3), rec(0), "\n";
$h = function () { static $n = 5; return $n++; }; $h(); $h();
$show = fn($c) => json_encode((new ReflectionFunction($c))->getStaticVariables());
echo 'reflection ', $show($h), $show(clone $h), $show($make()), json_encode((new ReflectionMethod('A', 'up'))->getStaticVariables()), json_encode((new ReflectionMethod('B', 'up'))->getStaticVariables()), json_encode((new ReflectionMethod('C', 'up'))->getStaticVariables()), "\n";
array_map(function () { static $n = 0; $n++; echo $n; }, [1, 2, 3]); echo " array_map\n";
abstract class M { static function one() { static $i = []; return $i[static::class] ??= count($i); } } class M1 extends M {} class M2 extends M {}
echo 'per called class ', M1::one(), M2::one(), M1::one(), "\n";
$x = function () { static $n = 0; return ++$n; }; $x(); $i = $x->__invoke(...); echo 'invoke ', $i(), $x(), $i(), ' ', $x->__invoke(), call_user_func([$x, '__invoke']), $x(), "\n";
$c = counter(...); $before = $c(); $b = Closure::bind($c, null); $k = clone $c; echo 'bound function ', $b() - $before, $c() - $before, $k() - $before, $b() - $before, counter() - $before, "\n";
$g = function () { static $n = 0; yield ++$n; yield ++$n; }; $h = clone $g; foreach ([$g, $g, $h] as $q) foreach ($q() as $v) echo $v; echo " generator closures\n";
$p = $x->call(...); echo 'call bound ', $p(new A) - $x(), "\n";
$s = function () { static $me; $me ??= [Closure::getCurrent()]; return count($me); }; echo 'itself ', $s(), $s(), "\n"; unset($s); gc_collect_cycles();
class Z { public $f; function __destruct() { echo "gone\n"; } } $z = new Z; $z->f = function () use ($z) { static $v; $v = $z; return 1; }; ($z->f)(); unset($z); echo gc_collect_cycles() > 0 ? 'collected' : 'kept', "\n";
trait V { abstract static function ab(); static function two() { static $n = 0; return ++$n; } } trait W { use V; } class X1 { use V, W; static function ab() {} } echo 'twice ', X1::two(), X1::two(), "\n";
trait HP { public int $h { get { static $n = 0; return ++$n; } } } class HA { use HP; } class HB { use HP; } echo 'hooks ', (new HA)->h, (new HA)->h, (new HB)->h, "\n";
eval('class EV { use T; }'); echo 'eval ', EV::up(), EV::up(), "\n";
$an = []; for ($i = 0; $i < 2; $i++) { $an[] = new class { use T; }; } echo 'anonymous ', $an[0]::up(), $an[1]::up(), "\n";
class PR { use T { up as private hid; } static function go() { return [self::hid(), self::up(), self::hid()]; } } echo 'private alias ', implode(PR::go()), "\n";
class Par { use T; } class Chi extends Par { static function up() { return parent::up() * 10; } } echo 'parent ', Chi::up(), Par::up(), Chi::up(), "\n";
echo 'fresh copy '; T::up(); eval('class Late { use T; }'); echo Late::up(), "\n";
foreach ([1, 2] as $_) { (function () { static $a = 1, $b = [2]; $b[] = $a++; echo count($b), $a, ' '; })(); } echo "called at once\n";
echo implode(array_map(fn($q) => (function () { static $n = 0; return ++$n; })(), [1, 2])), usort($an, function ($a, $b) { static $n = 0; echo 'u', ++$n; return 0; }), "\n";
trait Need { abstract public static function f(); } trait Have { public static function f() { static $n = 0; return ++$n; } }
class N1 { use Need, Have; } class N2 { use Need, Have; } class N3 { use Have, Need; } echo 'replaces an abstract one ', N1::f(), N2::f(), N1::f(), N3::f(), "\n";
trait PT { static function f($a, $b) { static $n = 0; return ++$n; } function i($a, $b) { static $n = 0; return ++$n . __FUNCTION__; } static function plain($a, $b) { return static::class . $a . $b; } }
class PC { use PT { f as g; i as j; plain as other; } } class PD extends PC { static function plain($a, $b) { return 'overridden'; } }
$p = PC::g(?, 0); echo 'partial of an alias ', PC::f(0, 0), $p(0), PC::g(0, 0), ' ';
$o = new PC; $q = $o->j(?, 0); echo $o->i(0, 0), $q(0), $o->j(0, 0), ' '; $q = [$o, 'J'](?, 0); echo $q(0), ' ';
foreach (['other', 'plain'] as $name) { $q = ['PD', $name](?, 2); echo $q(1), ' '; } echo "\n";
class PI { use PT { i as __invoke; } } $o = new PI; $p = $o(?, 0); echo 'partial of an object ', $o->i(0, 0), $p(0), $o(0, 0), "\n";
try { PC::g(?); } catch (Error $e) { echo $e->getMessage(), "\n"; }
$f = function ($hold = false) { static $n = 1; if ($hold) { $GLOBALS['r'] =& $n; } return ++$n; };
$f(true); $g = clone $f; $h = $f->bindTo(null); $r = 9; echo 'referred to ', $f(), ' ', $g(), ' ', $h(), ' ', $r;
unset($r); $g = clone $f; echo ' still held ', $g(), $f(), $h(), "\n";
$f = function ($hold = false) { static $n = 1; if ($hold) { $GLOBALS['s'] =& $n; } return ++$n; };
$f(true); unset($s); $g = clone $f; echo 'no longer ', $f(), $f(), $g(), "\n";
$f = function () { static $n = 0; $n++; $c = clone Closure::getCurrent(); return $n < 3 ? $c() : $n; }; echo 'cloned while it runs ', $f(), $f(), "\n";
$g = function () { static $n = 0; yield ++$n; }; foreach ([$g->call(new A), $g->call(new A), $g(), $g->call(new A)] as $q) foreach ($q as $v) echo $v; echo " generator call\n";
$x = function () { static $n = 0; return ++$n; }; echo 'call ', $x->call(new A), $x(), $x->call(new A), $x(), "\n";
$i = $x->__invoke(...); $j = clone $i; $k = $i->bindTo(new A); echo 'copy of invoke ', $i(), $j(), $x(), $k(), ' ', $i === $x ? 'the closure' : 'another', ' ', Closure::fromCallable([$x, '__invoke']) === $x ? 'the closure' : 'another', "\n";
class Y { public $g; public $f; function __destruct() { echo "gone\n"; } }
function cycles($how) {
    $y = new Y;
    $f = function ($o = null) { static $k; if ($o) $k = $o; yield 1; yield 2; };
    if ($how == 'call') { $gen = $f->call($y, $y); $gen->current(); } elseif ($how == 'plain') { $gen = $f($y); $gen->current(); }
    else { $f = function ($o = null) { static $k; $k = $o; }; $f($y); $gen = $f->__invoke(...); }
    $y->g = $gen; $y->f = $f;
}
foreach (['call', 'plain', 'invoke'] as $how) { cycles($how); echo gc_collect_cycles() > 0 ? 'collected ' : 'kept ', $how, "\n"; }
function fin($n) { try { if ($n) return; } finally { static $q = 10; echo ++$q, ' '; } } fin(1); fin(0); fin(1); echo json_encode((new ReflectionFunction('fin'))->getStaticVariables()), " finally\n";
eval('function dup() { static $a = 1; ' . str_repeat("\n static \$a = 1;", 65537) . ' }'); echo "not reached\n";
