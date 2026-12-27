<?php
// The same, with other values waiting in registers (they are followed up to 64 at once).
class Key { public $n; function __construct($n) { $this->n = $n; } function __toString(): string { return "$this->n"; } function __destruct() { echo "~$this->n "; } }
class Bag implements ArrayAccess { public $d = []; function offsetExists($o): bool { return isset($this->d["$o"]); } function offsetGet($o): mixed { return $this->d["$o"]; } function offsetSet($o, $v): void { $this->d["$o"] = $v; } function offsetUnset($o): void {} }
function k($x) { echo "k$x "; return $x; } function n(...$a) { return count($a); }
foreach ([1, 20, 40, 50] as $n) foreach (['', "'w'"] as $there) {
    echo $n, $there, ': ', trim(ob($n, $there)), "\n";
}
function ob($n, $there) { ob_start(); $before = implode(', ', array_fill(0, $n, 'intdiv($one, 1)')); eval("\$one = 1; \$o = new Bag; " . ($there ? "\$o['x'] = $there;" : '') . " \$r = n($before, \$o[new Key('x')] ??= k('v')); echo '| ', \$r, ' ', json_encode(\$o->d);"); return ob_get_clean(); }
