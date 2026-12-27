<?php
// Dynamic class/member evaluation order, error checks, folded class keys, and parse errors (#752).

// 1. Dynamic static writes, reads, compound ops, and direct ??=
class A1 { public static $x = 1; }
class B1 { public static $x = 2; }
$c = A1::class;
$c::${"x"} = ($c = B1::class);
echo "1a:", A1::$x, ",", B1::$x, "\n";

A1::$x = 1; B1::$x = 2;
$c = A1::class;
$c::$x = ($c = B1::class);
echo "1c:", A1::$x, ",", B1::$x, "\n";

A1::$x = 1; B1::$x = 2;
$c = A1::class;
echo "1d:", $c::${($c = B1::class) ? "x" : "x"}, "\n";

A1::$x = 1; B1::$x = 2;
$c = A1::class;
echo "1b:", $c::${($c = B1::class) ? "x" : "x"} ??= 5, "\n";

A1::$x = null; B1::$x = null;
$c = A1::class;
echo "1e:", $c::${($c = B1::class) ? "x" : "x"} ??= 5, ",", var_export(A1::$x, true), ",", var_export(B1::$x, true), "\n";

A1::$x = 10; B1::$x = 20;
$c = A1::class;
echo "1f:", $c::${($c = B1::class) ? "x" : "x"} += 1, ",", A1::$x, ",", B1::$x, "\n";

$c = null; $i = 0;
try { $c::$x = ($i = 1); } catch (Throwable $e) { echo "1g:", get_class($e), ":", $e->getMessage(), " i=$i\n"; }
$c = null; $i = 0;
try { $c::${$i++} ??= 5; } catch (Throwable $e) { echo "1h:", get_class($e), ":", $e->getMessage(), " i=$i\n"; }

// 2. Dynamic first-class callables & partials: class capture, validation order, non-string method
class A2 {
    public static function f($x = '') { echo "A2$x\n"; }
    public static function __callStatic($n, $a) { echo "called:$n\n"; }
}
class B2 {
    public static function f($x = '') { echo "B2$x\n"; }
}
$c = A2::class;
$cb = $c::{($c = B2::class) ? "f" : "f"}(...);
echo "2a:"; $cb();
$c = A2::class;
$p = $c::{($c = B2::class) ? "f" : "f"}(?);
echo "2a-partial:"; $p("!");

$m = 42;
try { (A2::$m(...))(); } catch (Throwable $e) { echo "2b:", get_class($e), ":", $e->getMessage(), "\n"; }
$c = A2::class;
try { ($c::$m(...))(); } catch (Throwable $e) { echo "2c:", get_class($e), ":", $e->getMessage(), "\n"; }
try { Missing752::$m(...); } catch (Throwable $e) { echo "2m:", get_class($e), ":", $e->getMessage(), "\n"; }
$c = 123;
try { $c::{(print "M ") ? "f" : "f"}(...); } catch (Throwable $e) { echo "2f:", get_class($e), ":", $e->getMessage(), "\n"; }

// 3. Nullsafe & normal dynamic method calls: method checked before args, non-string error
class A3 {
    private function priv() {}
    public function __call($n, $a) { echo "magic:$n:", $a[0], "\n"; }
}
class A3Plain {
    private function priv() {}
}
$o = new A3Plain;
$m = "missing";
try { $o?->$m(print "ARG"); } catch (Throwable $e) { echo "3a:", get_class($e), ":", $e->getMessage(), "\n"; }
$m = 42;
try { $o?->$m(print "ARG"); } catch (Throwable $e) { echo "3b:", get_class($e), ":", $e->getMessage(), "\n"; }
$m = "missing";
try { $o->$m(print "ARG"); } catch (Throwable $e) { echo "3c:", get_class($e), ":", $e->getMessage(), "\n"; }
$m = 42;
try { $o->$m(print "ARG"); } catch (Throwable $e) { echo "3d:", get_class($e), ":", $e->getMessage(), "\n"; }
$n = 5; $m = "foo";
try { $n?->$m(print "ARG"); } catch (Throwable $e) { echo "3e:", get_class($e), ":", $e->getMessage(), "\n"; }
$m = "priv";
try { $o?->$m(print "ARG"); } catch (Throwable $e) { echo "3f:", get_class($e), ":", $e->getMessage(), "\n"; }
$om = new A3; $m = "foo";
echo "3g:"; $om?->$m(123);

// 4. Folded and constant-expression `class` keys
class A4 { const A = 99; }
try { var_dump(A4::{1 ? "class" : "X"}); } catch (Throwable $e) { echo "4a:", get_class($e), ":", $e->getMessage(), "\n"; }
const K4 = "class";
const K4U = "CLASS";
const K4A = "A";
class D4a { const X = A4::{K4}; }
class D4b { const X = A4::{K4U}; }
class D4c { const X = A4::{K4A}; }
try { var_dump(D4a::X); } catch (Throwable $e) { echo "4b:", get_class($e), ":", $e->getMessage(), "\n"; }
try { var_dump(D4b::X); } catch (Throwable $e) { echo "4d:", get_class($e), ":", $e->getMessage(), "\n"; }
echo "4e:", D4c::X, "\n";
$k = "class";
echo "4c:", A4::{$k}, "\n";

// 5. Autoload order: literal/folded string class vs dynamic variable class
spl_autoload_register(function ($c) {
    if (str_starts_with($c, "Late752")) {
        echo "auto:$c ";
        eval("class $c { const A = 1; }");
    }
});
function n752() { echo "name "; return "A"; }
echo "5a:"; echo "Late752A"::{n752()}, "\n";
echo "5c:"; echo ("Late" . "752C")::{n752()}, "\n";
$lc = "Late752B";
echo "5b:"; echo $lc::{n752()}, "\n";

// 6. Parser recovery produces catchable ParseError
foreach (['C::{"A"}++;', '++C::{"A"};', 'C::$;', 'C::;', 'FOO++;', '++FOO;', '[$x]++;', 'list($x)++;', '($x)++;', '++($x);', '($o->p)++;', '++($o->p);', '++($a[0]);', '++(C::$p);', '++(foo());'] as $code) {
    try { eval($code); echo "ran\n"; } catch (ParseError $e) { echo "6:ParseError\n"; }
}
$po = (object)['p' => 1]; ($po)->p++; ++($po)->p; echo "6-paren-prop:", $po->p, "\n";

// 7. Dynamic StaticCall: validation before args, visibility, and self/parent LSB forwarding
class B1C {
    private static function priv() { echo "RAN_PRIV\n"; }
    public static function who() { return static::class; }
}
class B1D extends B1C {
    public static function test() {
        $m = 'who';
        return [parent::$m(), parent::{'who'}(), self::$m(), self::{'who'}()];
    }
}
class B1E extends B1D {}
$null = null;
try { B1C::{$null?->foo}(); } catch (Throwable $e) { echo "7a:", $e->getMessage(), "\n"; }
$m = 'missing';
try { B1C::$m(print "ARG "); } catch (Throwable $e) { echo "7b:", $e->getMessage(), "\n"; }
$m = 'priv';
try { B1C::$m(); } catch (Throwable $e) { echo "7c:", $e->getMessage(), "\n"; }
$c = B1C::class;
try { ($c::$m(...))(); } catch (Throwable $e) { echo "7d:", $e->getMessage(), "\n"; }
try { ($c::priv(...))(); } catch (Throwable $e) { echo "7d2:", $e->getMessage(), "\n"; }
echo "7d3:"; ((new A2)::{'missing'}(...))();
echo "7e:", json_encode(B1E::test()), "\n";

// 8. Dynamic MethodCall with named/spread args, FCC, partials, and static partials
class B2M1 { public function f($a = 1) { return "M1:$a"; } }
class B2M2 { public function f($a = 1) { return "M2:$a"; } }
$o = new B2M1;
echo "8a:", $o->{($o = new B2M2) ? 'f' : 'f'}(a: 9), "\n";
$o = new B2M1;
$cb = $o->{($o = new B2M2) ? 'f' : 'f'}(...);
echo "8b:", $cb(), "\n";
$o = new B2M1;
echo "8b2:", $o->{($o = new B2M2) ? 'f' : 'f'}(), "\n";
$o = new B2M1; $m = 'missing';
try { $o->$m(a: print "ARG1 "); } catch (Throwable $e) { echo "8c:", $e->getMessage(), "\n"; }
try { $o->$m(print "ARG2 ", ?); } catch (Throwable $e) { echo "8d:", $e->getMessage(), "\n"; }
$m = 42;
try { $o->$m(a: 1); } catch (Throwable $e) { echo "8e:", $e->getMessage(), "\n"; }
try { $o->$m(...); } catch (Throwable $e) { echo "8f:", $e->getMessage(), "\n"; }
class B2SPlain {}
$sm = 'missing';
try { B2SPlain::$sm(print "ARG3 ", ?); } catch (Throwable $e) { echo "8g:", $e->getMessage(), "\n"; }
try { B2SPlain::missing(print "ARG4 ", ?); } catch (Throwable $e) { echo "8h:", $e->getMessage(), "\n"; }

// 9. Literal & folded string class operands: no early autoload
spl_autoload_register(function ($c) {
    if (str_starts_with($c, "LateC")) {
        echo "auto:$c ";
        eval("class $c { public static \$x = 1; public static function f() { return 'ok'; } }");
    }
});
function step752($s) { echo "$s "; return $s; }
echo "9a:"; $r = "LateC1"::${step752("x")}; echo "$r\n";
echo "9b:"; "LateC2"::$x = step752("rhs"); echo "done\n";
echo "9c:"; "LateC3"::${step752("x")} = step752("rhs"); echo "done\n";
echo "9d:"; $cb = "LateC4"::{step752("f")}(...); echo $cb(), "\n";
echo "9e:"; $cb = ("Late" . "C5")::{step752("f")}(...); echo $cb(), "\n";
echo "9f:"; echo "LateC6"::{step752("f")}(), "\n";

// 10. Top-level const, parameter default, and static-var `class` key behavior
try { eval('const TOP752 = A4::{K4}; var_dump(TOP752);'); } catch (Throwable $e) { echo "10a:", get_class($e), ":", $e->getMessage(), "\n"; }
function f752_param($x = A4::{K4}) { return $x; }
try { var_dump(f752_param()); } catch (Throwable $e) { echo "10b:", get_class($e), ":", $e->getMessage(), "\n"; }
function f752_static() { static $s = A4::{K4}; return $s; }
echo "10c:", f752_static(), "\n";
class D10 { const X = 'A4'::A; const Y = ('A' . '4')::{'A'}; }
echo "10d:", D10::X, ",", D10::Y, "\n";
