<?php
foreach ([254, 255, 256, 300] as $n) {
    $ps = implode(',', array_map(fn($i) => '$p' . $i, range(1, $n)));
    eval("function w$n($ps, int \$last) { return \$last; } function v$n($ps, int ...\$rest) { return \$rest; } function r$n($ps, int &...\$rest) { \$rest[0]++; }
          function c$n($ps, (A&B)|C \$last) { return get_class(\$last); } class K$n { function m($ps, float \$last) { return \$last; } }
          function g$n($ps, int \$last) { yield \$last; } function t$n(" . preg_replace('/\$/', 'int \$', $ps) . ", ?string \$last = null) { return \$last; }");
    $a = array_fill(0, $n, 0);
    $try = function ($f) { try { var_dump($f()); } catch (TypeError $e) { echo preg_replace('/, called.*/', '', $e->getMessage()), "\n"; } };
    foreach (["5", 7, [], new C, new D] as $x) {
        $try(fn() => "w$n"(...$a, ...[$x]));
        $try(fn() => "v$n"(...$a, ...[1, $x]));
        $try(fn() => "c$n"(...$a, ...[$x]));
        $try(fn() => (new ("K$n"))->m(...$a, ...[$x]));
        $try(fn() => "g$n"(...$a, ...[$x])->current());
        $try(fn() => "t$n"(...$a, ...[$x]));
    }
    $args = $a; $q = "3"; $args[] = &$q; "r$n"(...$args); var_dump($q);
}
interface A {} interface B {} class C {} class D {}
