<?php
$o = unserialize('O:3:"Abc":2:{s:1:"a";i:1;s:1:"b";a:1:{i:0;i:5;}}');
function t($n, $f) { echo "-- $n\n"; try { var_dump($f()); } catch (Error $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; } }
t('get', fn() => $o->a);
t('get missing', fn() => $o->zz);
t('isset', fn() => isset($o->a));
t('empty', fn() => empty($o->a));
t('??', fn() => $o->a ?? 'default');
t('?->', fn() => $o?->a);
t('set', fn() => $o->a = 2);
t('unset', function () use ($o) { unset($o->a); });
t('op', fn() => $o->a .= 'x');
t('++', fn() => $o->a++);
t('ref', function () use ($o) { $r = &$o->a; return $r; });
t('dim get', fn() => $o->b[0]);
t('dim set', fn() => $o->b[] = 1);
t('call', fn() => $o->m(1));
t('static', fn() => $o::X);
t('closure', fn() => $o());
t('dynamic', function () use ($o) { $n = 'a'; return $o->$n; });
t('property_exists', fn() => property_exists($o, 'a'));
t('is_object', fn() => is_object($o));
t('get_class', fn() => get_class($o));
t('cast', fn() => (array) $o);
t('get_object_vars', fn() => get_object_vars($o));
t('foreach', function () use ($o) { foreach ($o as $k => $v) echo "$k\n"; });
t('var_dump', fn() => $o);
t('serialize', fn() => serialize($o));
t('clone', fn() => serialize(clone $o));
t('json', fn() => json_encode($o));
t('compare', fn() => $o == clone $o);
$new = new __PHP_Incomplete_Class;
t('new get', fn() => $new->q);
t('new set', fn() => $new->q = 1);
t('new', fn() => serialize($new));
t('new call', fn() => $new->go());
t('named', function () { $o = unserialize('O:3:"abC":1:{s:27:"__PHP_Incomplete_Class_Name";s:3:"zzz";}'); var_dump($o); return serialize($o); });
class Has { public $o; } $h = new Has; $h->o = $o;
t('nested get', fn() => $h->o->a);
t('nested set', fn() => $h->o->a = 1);
t('method_exists', fn() => method_exists($o, 'm'));
t('extract', function () use ($o) { ['a' => $x] = (array) $o; return $x; });
// Private and protected properties stay so, and what asks for a method.
class X { private $secret = 7; protected $p = 8; public $u = 9; }
function u($n, $f) { echo "-- $n\n"; try { var_dump($f()); } catch (Error $e) { do { echo get_class($e), ': ', $e->getMessage(), "\n"; } while ($e = $e->getPrevious()); } }
$s = serialize(new X); $o = unserialize($s, ['allowed_classes' => false]);
u('same bytes', fn() => serialize($o) === $s);
u('json', fn() => json_encode($o));
u('cast', fn() => array_map('bin2hex', array_keys((array) $o)));
u('vars', fn() => [get_object_vars($o), count(get_mangled_object_vars($o))]);
u('foreach', function () use ($o) { foreach ($o as $k => $v) echo "$k => $v\n"; });
u('dump', fn() => $o); print_r($o); var_export($o); echo "\n";
u('compare', fn() => [$o == clone $o, $o == unserialize($s, ['allowed_classes' => false]), $o == unserialize(str_replace('i:7', 'i:6', $s), ['allowed_classes' => false])]);
u('clone', fn() => serialize(clone $o) === $s);
u('query', fn() => @http_build_query($o));
$n = unserialize('O:3:"Nop":0:{}');
u('is_callable', fn() => is_callable([$n, 'missing']));
u('is_callable syntax', fn() => is_callable([$n, 'missing'], true));
u('call_user_func', fn() => call_user_func([$n, 'missing']));
u('call_user_func_array', fn() => call_user_func_array([$n, 'missing'], []));
u('array_map', fn() => array_map([$n, 'missing'], [1]));
u('usort', function () use ($n) { $a = [2, 1]; return usort($a, [$n, 'missing']); });
u('call', fn() => [$n, 'missing']());
u('fromCallable', fn() => Closure::fromCallable([$n, 'missing']));
function c(callable $c) {} u('callable type', fn() => c([$n, 'missing']));
u('setValue', function () use ($o) { (new ReflectionProperty($o, 'u'))->setValue($o, 3); });
u('getValue', fn() => (new ReflectionProperty($o, 'u'))->getValue($o));
// A property whose class declares it no longer: it keeps the name it came with.
class Now { public $q = 1; }
$m = @unserialize("O:3:\"Now\":2:{s:4:\"\0*\0z\";i:1;s:6:\"\0Now\0w\";i:2;}");
u('gone', fn() => $m); u('gone json', fn() => json_encode($m)); u('gone keys', fn() => array_map('bin2hex', array_keys((array) $m))); u('gone read', fn() => $m->z ?? 'none');
// Two private properties of one name, objects inside objects, and what a refused write leaves.
class Par { private $s = 7; protected $p = 8; public $u = 9; public $o; } class Chi extends Par { private $s = 1; }
$mk = fn($x) => unserialize(serialize($x), ['allowed_classes' => false]);
u('two of a name', fn() => [serialize($mk(new Chi)) === serialize(new Chi), count((array) $mk(new Chi)), $mk(new Par) == $mk(new Chi)]);
u('nested', function () use ($mk) { $x = new Par; $x->o = [$y = new Chi, $y, new Chi]; return serialize($mk($x)) === serialize($x); });
u('known again', fn() => get_class(unserialize(serialize($mk(new Chi)))));
foreach (['write' => fn($o) => $o->u = 1, '++' => fn($o) => $o->u++, '[]' => function ($o) { $o->u[] = 1; }, '??=' => fn($o) => $o->zz ??= 1, 'unset' => function ($o) { unset($o->u); }, 'reference' => function ($o) { $r = &$o->u; }] as $what => $f)
    u("$what, then the object", function () use ($mk, $f) { $o = $mk(new Par); try { $f($o); } catch (Error $e) { echo $e->getMessage(), "\n"; } return serialize($o) === serialize(new Par); });
u('first-class callable', fn() => $mk(new Par)->m(...));
u('foreach two private same name', function () use ($mk) { $pairs = []; foreach ($mk(new Chi) as $k => $v) $pairs[] = "$k=>$v"; return $pairs; });
