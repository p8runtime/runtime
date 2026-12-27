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
foreach (['C::{"A"}++;', '++C::{"A"};', 'C::$;', 'C::;'] as $code) {
    try { eval($code); echo "ran\n"; } catch (ParseError $e) { echo "6:ParseError\n"; }
}
