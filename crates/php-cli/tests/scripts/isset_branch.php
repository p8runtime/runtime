<?php
// A branch on isset() of one key: the answer and the branch are one
// instruction when nothing else reads the answer. Each case beside the
// ones that must not be (the answer read again), warmed up and cold.

class Box implements ArrayAccess
{
    public function __construct(private array $in) {}
    public function offsetExists(mixed $k): bool
    {
        echo "[exists ", var_export($k, true), "]";
        if ($k === 'throw') {
            throw new RuntimeException('asked');
        }
        return isset($this->in[$k]);
    }
    public function offsetGet(mixed $k): mixed { echo "[get]"; return $this->in[$k]; }
    public function offsetSet(mixed $k, mixed $v): void {}
    public function offsetUnset(mixed $k): void {}
}

class D
{
    public function __construct(public string $n) {}
    public function __destruct() { echo "[gone {$this->n}]"; }
}

function ask($a, $k)
{
    $out = '';
    if (isset($a['k'])) { $out .= 'S'; } else { $out .= '-'; }
    if (!isset($a['k'])) { $out .= 's'; } else { $out .= '.'; }
    if (isset($a[7])) { $out .= 'I'; } else { $out .= '-'; }
    if (!isset($a[7])) { $out .= 'i'; } else { $out .= '.'; }
    if (isset($a[$k])) { $out .= 'R'; } else { $out .= '-'; }
    if (!isset($a[$k])) { $out .= 'r'; } else { $out .= '.'; }
    if (isset($a['7'])) { $out .= 'N'; } else { $out .= '-'; }
    $out .= isset($a[$k]) ? 'T' : 'F';
    if (isset($a['k']) && isset($a[$k])) { $out .= '&'; }
    if (isset($a['k']) || isset($a[$k])) { $out .= '|'; }
    if (isset($a['k'], $a[$k])) { $out .= '2'; }
    // The answer read again.
    if ($x = isset($a[$k])) { $out .= '='; }
    $out .= var_export($x, true);
    $y = isset($a['k']) && $k;
    $z = isset($a['k']) ?: 'other';
    return $out . var_export($y, true) . var_export($z, true);
}

function asked($a, $k)
{
    set_error_handler(function ($no, $m) { echo "[$m]"; return true; });
    try {
        echo ask($a, $k);
    } catch (Throwable $e) {
        echo get_class($e), ': ', $e->getMessage();
    }
    restore_error_handler();
    echo "\n";
}

$null = null;
$one = 1;
$objects = ['k' => new stdClass, 7 => &$null, 'r' => &$one];
$gap = ['a' => 1, 'k' => 2, 'z' => 3, 7 => 4];
unset($gap['k'], $gap[7]);
$cases = [
    'set' => ['k' => 1, 7 => 2, 'x' => 3],
    'null' => ['k' => null, 7 => null, 'x' => null],
    'false' => ['k' => false, 7 => 0, 'x' => ''],
    'empty' => [],
    'list' => [0, 1, 2, 3, 4, 5, 6, 7],
    'refs' => $objects,
    'removed' => $gap,
    'nothing' => null,
    'true' => true,
    'int' => 5,
    'float' => 1.5,
    'string' => 'eight ch',
    'object' => new Box(['k' => 1, 'x' => null]),
];
foreach ($cases as $name => $a) {
    foreach (['x', 'k', 7, '7', -1, 'r', null, 1.5, true] as $k) {
        echo $name, ' ', var_export($k, true), ': ';
        asked($a, $k);
    }
}
asked(['k' => 1], []);
asked(['k' => 1], new stdClass);
asked(new Box([]), 'throw');
asked(new stdClass, 'x');

// Not a variable; through a reference; one bound into itself.
function odd()
{
    if (isset($nope['k'])) { echo 'set'; } else { echo 'unset'; }
    $a = ['k' => ['k' => 5]];
    $r = &$a;
    if (isset($r['k'])) { echo ' set'; }
    if (!isset($r['q'])) { echo ' unset'; }
    if (isset($r['k']['k'])) { echo ' two'; }
    $a['me'] = &$a;
    if (isset($a['me'])) { echo ' self'; }
    if (isset($GLOBALS['one'])) { echo ' global'; }
    if (isset($GLOBALS['no such'])) { echo ' wrong'; }
    echo "\n";
}
odd();

// The array or the key a temporary: released once asked, before the branch.
function made($k) { return ['k' => new D("made $k"), 'n' => null]; }
function temporaries()
{
    foreach (['k', 'n'] as $k) {
        if (isset(made($k)[$k])) { echo "yes"; } else { echo "no"; }
        if (!isset(made($k)[$k . ''])) { echo "no"; } else { echo "yes"; }
        echo "\n";
    }
}
temporaries();

// Backward branches: the test at a loop's end.
function loops()
{
    $a = [3 => 1, 4 => 1, 5 => 1];
    $i = 3;
    while (isset($a[$i])) { $i++; }
    echo $i;
    $i = 0;
    do { $i++; } while (!isset($a[$i]));
    echo $i;
    for ($i = 5; isset($a[$i]); $i--) { unset($a[$i]); }
    echo $i, count($a), "\n";
}
loops();

// More temporaries than are freed one by one: the answer's register may
// hold what an earlier expression left there.
function many($a)
{
    $x = [[1, [2, [3, [4, [5, [6, [7, [8, [9, [10, [11, [12, [13, [14, [15, [16, [17, [18, [19, [20,
        [21, [22, [23, [24, [25, [26, [27, [28, [29, [30, [31, [32, [33, [34, [35, [36, [37, [38, [39, [40,
        [$a, $a . 'b', $a . 'c']]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]];
    (new D('first'))->n . $a;
    $b = ['k' => 1];
    if (isset($b['k'])) { echo 'set'; } else { echo 'unset'; }
    if (isset($b[$a])) { echo 'set'; } else { echo 'unset'; }
    echo count($x), "\n";
}
many('q');

// In a try, a finally and a generator.
function gen($a)
{
    foreach (['k', 'q'] as $k) {
        try {
            if (isset($a[$k])) { yield $k => 'set'; } else { yield $k => 'unset'; }
        } finally {
            if (!isset($a[$k])) { echo '[f]'; }
        }
    }
}
foreach (gen(['k' => 1]) as $k => $v) { echo "$k $v\n"; }
try {
    if (isset((new Box([]))['throw'])) { echo 'wrong'; } else { echo 'wrong'; }
} catch (RuntimeException $e) {
    echo $e->getMessage(), ' at line ', $e->getLine(), "\n";
}

// An object an earlier condition left in the register the answer would be
// written to: it goes before the next line prints, not with the next write.
class Gone { public function __destruct() { echo 'D'; } }
class Maker { public function make() { return new Gone; } }
function left($a, $k) { if (new Gone()) {} if (isset($a[$k])) { echo 'B'; } echo "\n"; }
left([1], 0);
left([1], 5);
function in_loop($a, $k)
{
    for ($i = 0; $i < 3; $i++) {
        if (new Gone) {}
        if (!isset($a[$k])) { echo 'N'; } else { echo 'Y'; }
    }
    echo "\n";
}
in_loop([1], 0);
in_loop([1], 1);
function literal_keys($a)
{
    if (new Gone()) {}
    if (isset($a['x'])) { echo 'B'; }
    if (new Gone) {}
    if (isset($a[0])) { echo 'C'; }
    echo "\n";
}
literal_keys(['x' => 1, 5]);
function left_by_a_call($a, $k, $o)
{
    if ($o->make()) {}
    if (isset($a[$k])) { echo 'B'; }
    while (new Gone) { break; }
    if (isset($a[$k])) { echo 'E'; }
    echo "\n";
}
left_by_a_call([1], 0, new Maker);
function in_a_try($a, $k)
{
    try {
        if (new Gone) {}
        if (isset($a[$k])) { echo 'B'; }
        if (new Gone) {}
        if (!isset($a[$k])) { echo 'C'; }
    } finally {
        if (new Gone) {}
        if (isset($a[$k])) { echo 'F'; }
    }
    echo "\n";
}
in_a_try([1], 0);
in_a_try([1], 1);
