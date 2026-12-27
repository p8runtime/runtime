<?php
// #752: a class constant whose name is an expression, C::{expr}.
set_error_handler(function ($n, $m) { echo "  [$n] $m\n"; return true; });
function t(string $what, callable $f) {
    echo $what, ': ';
    try { echo json_encode($f(), JSON_PRESERVE_ZERO_FRACTION), "\n"; }
    catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
function f($v = 'A') { echo '<', is_scalar($v) ? $v : gettype($v), '>'; return $v; }
const A = 'B', NAME = 'A';
class C {
    const A = 'a', B = [1, ['k' => 2]], SUM = 1 + self::ONE, ONE = 1, F = 'f', a = 'small';
    const UNIT = Unit::One, OBJ = self::class;
    protected const PRO = 'pro'; private const PRI = 'pri';
    public static $A = 'static a', $n = 'A';
    static function selfs($n) { return self::{$n}; }
    static function statics($n) { return static::{$n}; }
    static function f() { return 'called ' . static::class . ' ' . implode(',', func_get_args()); }
    static function __callStatic($n, $a) { return "__callStatic $n"; }
    function __call($n, $a) { return "__call $n"; }
}
class D extends C { const A = 'd', ONE = 10; private const PRI = 'd pri'; static function parents($n) { return parent::{$n}; } }
interface I { const A = 'i'; }
class Impl implements I {}
trait T { const A = 't'; static function get($n) { return self::{$n}; } }
class UsesT { use T; }
enum Unit: string { case One = 'one'; case Two = 'two'; const Uno = self::One; static function pick($n) { return self::{$n}; } }
$n = 'A'; $c = 'D'; $o = new D;

t('literal', fn() => C::{'A'}); t('variable', fn() => C::{$n}); t('call', fn() => C::{f()});
t('concatenation', fn() => C::{'S' . 'UM'}); t('concatenation of variables', fn() => C::{$n . ''});
t('constant', fn() => C::{NAME}); t('constant with a constant\'s name', fn() => C::{A});
t('class constant', fn() => C::{C::{'OBJ'}[0]}); t('__CLASS__ word', fn() => C::{\NAME});
t('ternary', fn() => C::{$n ? 'ONE' : 'A'}); t('interpolated', fn() => C::{"{$n}"}); t('heredoc', fn() => C::{<<<X
    ONE
    X});
t('assignment', function () { $r = C::{$x = 'ONE'}; return [$r, $x]; });
t('match', fn() => C::{match (true) { default => 'F' }});
t('$c', fn() => $c::{$n}); t('$o', fn() => $o::{$n}); t('new', fn() => (new C)::{$n}); t('string class', fn() => 'C'::{$n}); t('(expr)', fn() => ('C')::{$n});
t('a property of it', fn() => (object)['c' => 'C']->c::{$n});
foreach (['C', 'D'] as $k) { t("$k self", fn() => $k::selfs('A')); t("$k static", fn() => $k::statics('A')); t("$k static SUM", fn() => $k::statics('SUM')); }
t('parent', fn() => D::parents('A')); t('parent private', fn() => D::parents('PRI')); t('self private', fn() => D::selfs('PRI')); t('static private', fn() => D::statics('PRI'));
t('interface', fn() => I::{$n}); t('from an interface', fn() => Impl::{$n});
t('trait', fn() => T::{$n}); t('trait\'s self', fn() => UsesT::get('A'));
t('case', fn() => Unit::{'One'}); t('case value', fn() => Unit::{'Two'}->value); t('case const', fn() => Unit::{'Uno'}->name); t('case self', fn() => Unit::pick('Two')); t('same case', fn() => Unit::{'One'} === Unit::One);
t('constant holding a case', fn() => C::{'UNIT'}->name);
t('offset', fn() => C::{'B'}[1]['k']); t('nested', fn() => C::{C::{'F'} === 'f' ? 'A' : 'B'});
$k = 'class'; t('literal class', fn() => C::{'class'}); t('literal CLASS', fn() => C::{'CLASS'}); t('variable class', fn() => C::{$k}); t('variable ClAsS', fn() => C::{'Cl' . strtolower('ASS')});
t('$o class', fn() => $o::{$k}); t('$o literal class', fn() => $o::{'class'}); t('$c class', fn() => $c::{$k}); t('static class', fn() => D::statics('class')); t('self class', fn() => D::selfs('class')); t('trait class', fn() => T::{$k}); t('missing class class', fn() => Nope::{$k}); t('missing class literal class', fn() => Nope::{'class'});
t('undefined', fn() => C::{'NOPE'}); t('undefined variable', fn() => C::{$undefined}); t('other case', fn() => C::{'a'}); t('wrong case', fn() => C::{'sum'}); t('empty', fn() => C::{''}); t('digits', fn() => C::{'1'}); t('nul', fn() => C::{"A\0"}); t('$A', fn() => C::{'$A'});
t('private', fn() => C::{'PRI'}); t('protected', fn() => C::{'PRO'});
t('missing class', fn() => Nope::{'A'}); t('missing class in a variable', function () { $c = 'Nope'; return $c::{'A'}; });
foreach ([1, 1.5, true, null, [], ['A'], new C, new class { function __toString() { return 'A'; } }, STDERR] as $v) t(get_debug_type($v), fn() => C::{$v});
t('literal 1', fn() => C::{1}); t('literal null', fn() => C::{null}); t('literal array', fn() => C::{['A']});
t('reference', function () { $n = 'A'; $r = &$n; return C::{$r}; });
foreach ([1, null, 1.5, []] as $v) t('class ' . get_debug_type($v), fn() => $v::{'A'});

echo "-- order\n";
spl_autoload_register(function ($c) { echo "(load $c)"; if ($c == 'Late') { class Late0 { const A = 'late'; } class_alias('Late0', 'Late'); } });
t('named class', fn() => Late::{f()}); t('missing named', fn() => Gone::{f()});
t('class expression first', fn() => f('C')::{f('ONE')}); t('missing expression', fn() => f('Gone2')::{f()}); t('missing variable', function () { $c = 'Gone3'; return $c::{f()}; });
t('changed by the name', function () { $c = 'C'; return [$c::{($c = 'D') ? 'A' : 'B'}, $c]; });
t('throws in the name', fn() => C::{(function () { throw new Exception('name'); })()}); t('missing and throws', fn() => Gone4::{(function () { throw new Exception('name'); })()});
t('not a name', fn() => Gone5::{f(1)}); t('not a class nor a name', function () { $c = 1; return $c::{f(1)}; });

echo "-- a site whose name, class or scope changes\n";
$r = []; foreach (['A', 'ONE', 'A', 'F', 'SUM', 'SUM', 'class', 'A', 'NOPE', 'A'] as $x) try { $r[] = C::{$x}; } catch (Error $e) { $r[] = $e->getMessage(); } echo json_encode($r), "\n";
$r = []; foreach (['C', 'D', 'I', 'Impl', 'C'] as $x) foreach (['A', 'class'] as $y) $r[] = $x::{$y}; echo json_encode($r), "\n";
$r = []; foreach (['C', 'D', 'C', 'D'] as $x) { $r[] = $x::statics('A'); $r[] = $x::selfs('A'); $r[] = $x::statics('ONE'); } echo json_encode($r), "\n";
$g = function ($n) { return static::{$n}; }; $r = []; foreach ([C::class, D::class, C::class] as $s) foreach (['A', 'PRI', 'PRO'] as $x) try { $r[] = Closure::bind($g, null, $s)($x); } catch (Error $e) { $r[] = $e->getMessage(); } echo json_encode($r), "\n";

echo "-- where it can stand\n";
t('??', fn() => C::{'A'} ?? 'none'); t('?? undefined', fn() => C::{'NOPE'} ?? 'none'); t('?? offset', fn() => C::{'B'}[5]['x'] ?? 'none'); t('isset offset', fn() => [isset(C::{'B'}[1]['k']), isset(C::{'B'}[7]), empty(C::{'B'}[0])]); t('?: ', fn() => C::{'ONE'} ?: 2);
t('argument', fn() => max(C::{'ONE'}, C::{'SUM'})); t('default', function ($x = C::{'A'}) { return $x; });
t('string', fn() => 'x' . C::{'A'} . "y"); t('instanceof', fn() => C::{'UNIT'} instanceof Unit); t('switch', function () { switch ('a') { case C::{'A'}: return 'yes'; } });
t('list', function () { [$a, [, $b]] = [C::{'A'}, C::{'B'}]; return [$a, $b]; }); t('by reference', function () { $x = [C::{'B'}]; foreach ($x[0] as &$v) $v = 9; return [$x, C::{'B'}]; });
t('call on it', fn() => C::{'OBJ'}::f(1)); t('method of a case', fn() => Unit::{'One'}->name); t('invoked', function () { return (C::{'OBJ'} . '::f')(2); });

echo "-- calls\n";
t("C::{'f'}()", fn() => C::{'f'}(1, 2)); t('C::{$m}()', function () { $m = 'f'; return C::{$m}(3); }); t('C::{K}()', fn() => C::{NAME}()); t('C::{A}()', fn() => C::{A}());
t('$o::{}()', fn() => $o::{'f'}(4)); t('missing', fn() => C::{'g'}()); t('first-class', fn() => (C::{'f'}(...))(5));
class P { public $A = 'prop A', $B = 'prop B'; function A() { return 'method A'; } function B() { return 'method B'; } }
$p = new P; t('$p->{A}', fn() => $p->{A}); t('$p->{A}()', fn() => $p->{A}()); t('$p->A', fn() => [$p->A, $p->A()]); t('$p?->{A}', fn() => [$p?->{A}, $p?->{A}()]);
t('static property', fn() => [C::$A, C::$$n, C::${'A'}, C::$n]);

echo "-- constant expressions\n";
const K1 = C::{'A'}; const K2 = C::{A . ''}; echo K1, ' ', json_encode(K2), "\n";
class E1 { const X = 'Y', Y = 'the y', Z = self::{self::X}, V = Unit::{'One'}, W = Unit::{'Two'}->value; public $p = self::{'Y'}; static $s = C::{'ONE'} + 1; }
class E2 { const CLS = C::{'cla' . 'ss'}; const BAD = C::{'NOPE'}; const NUM = C::{1}; }
t('constant', fn() => [E1::Z, E1::V, E1::W, (new E1)->p, E1::$s]); t('class in one', fn() => E2::CLS); t('undefined in one', fn() => E2::BAD); t('not a name in one', fn() => E2::NUM);
function st() { static $s = C::{'SUM'}; return $s++; } st(); echo st(), "\n";
#[Attribute] class At { function __construct(public $v) {} } #[At(C::{'A'})] class Marked {} echo (new ReflectionClass('Marked'))->getAttributes()[0]->newInstance()->v, "\n";
eval('t("eval", fn() => C::{"A"});');
