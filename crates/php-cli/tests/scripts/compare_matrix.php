<?php
// Every pair of a matrix of values with <=>, == and ===: a row for each
// value on the left, a column for each on the right (the values of
// crates/p8-runtime/tests/gen_semantics.php, whose unit test leaves out the
// arrays that have to be walked).
set_error_handler(fn () => true);
$values = [null, true, false, 0, 1, -1, 1.5, -0.0, INF, NAN, PHP_INT_MAX, 9.2233720368547758E18,
    "", "0", "1", "1.0", "abc", "1e3", " 1", "1 ", "01", "-1", "a", "A", "9223372036854775808", " ", "0.0",
    [], [1], [1, 2], ["a" => 1], [1 => 2, 0 => 1], [0 => 1, 1 => 2], ["a" => 1, "b" => 2], ["b" => 2, "a" => 1]];
foreach ($values as $i => $a) {
    echo $i, ':';
    foreach ($values as $b) {
        echo ' ', ['<', '=', '>'][($a <=> $b) + 1], $a == $b ? 'e' : '-', $a === $b ? 'i' : '-';
    }
    echo "\n";
}
