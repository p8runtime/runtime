<?php
// A deprecated built-in method says so on every call, however it is made.
set_error_handler(function ($n, $m) { static $i = 0; echo ++$i, " [$m]\n"; return true; });
class A { function m() {} } trait T { static function t() {} static function n() { return 1; } } class Kid extends SplObjectStorage { function up($o) { parent::attach($o); } }
function arg($n) { echo "argument $n\n"; return new stdClass; }
$r = new ReflectionMethod('A', 'm'); $p = new SplObjectStorage; $o = new stdClass; $k = new Kid;
for ($i = 0; $i < 3; $i++) { $r->setAccessible(true); $p->attach($o); $p->contains($o); T::t(); $k->up($o); $k->contains($o); call_user_func([$p, 'contains'], $o); array_map([$p, 'contains'], [$o, $o]); }
$p->attach(arg(1)); $p?->attach(arg(2)); [$p, 'attach'](arg(3));
$f = $p->contains(...); echo "made\n"; $f($o); $f($o);
foreach ([$p, new ReflectionProperty('Exception', 'message'), $p] as $q) foreach ([0, 1] as $_) $q instanceof SplObjectStorage ? $q->detach($o) : $q->setAccessible(true);
function g($p, $o) { $p->attach($o); $p->offsetSet($o); return $p->count(); } g($p, $o); g($k, $o); echo g($p, $o), "\n";
$m = new ReflectionMethod('SplObjectStorage', 'attach'); $m->invoke($p, $o); $m->invoke($p, $o); var_dump($m->isDeprecated());
$c = [$p, 'contains']; $c($o); $c($o); is_callable($c);
$f = $p->contains(?); echo "made\n"; $f($o); $f($o); for ($i = 0; $i < 2; $i++) @$p->contains($o);
set_error_handler(function ($n, $m) { throw new Exception($m); });
for ($i = 0; $i < 2; $i++) try { $p->detach($o); echo "not reached\n"; } catch (Exception $e) { echo $e->getMessage(), ' ', count($p), "\n"; }
