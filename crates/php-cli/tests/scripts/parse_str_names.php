<?php
// parse_str() reads names as a request's are read, within the same limits.
function levels($v) { $n = 0; while (is_array($v)) { $n++; $v = reset($v); } return $n; }
foreach (['a=1&b[c][]=2&b[c][]=3&b[c][x]=4', 'a.b c=1&a.b[c.d e]=2', ' lead=1&  =2&=3&&x', 'a[=1&a[b=2&a[b.c d[e=3', 'a]=1&a[b]c=2&a[b]c[d]=3', 'a[ ]=1&a[ b ]=2&a[ b]=3&b[ ]=4',
    'a[1]=x&a[]=y&a[01]=z&a[-5]=w&a[]=v', 'a=1&a[b]=2&a=3', 'a[b]=1&a[b][c]=2', 'n[9223372036854775807]=1&n[]=2&n[][k]=3', '5=a&5[x]=b&05=c', "a%00b=1&c=x%00y&d[e%00f]=2", 
    '__Host-a=1&__Host.b=2&..Host-c=3&_[Host-d=4&__Secure-e[f]=5&_.Secure-g[h]=6', 'a%5Bb%5D=1&a+b=2&c%2=3&d%zz=4&e=%41%4', 'a==b=c&a%3Db=d', '[a]=1&[]=2&[=3', 'this=1&GLOBALS[x]=2', 'a[b][=1&a[b][c=2'] as $s) {
    parse_str($s, $o);
    echo json_encode($s), ' ', json_encode($o), "\n";
    if (function_exists('mb_parse_str')) {
        $ok = mb_parse_str($s, $m);
        if ([$ok, $m] !== [true, $o]) echo '  mb: ', json_encode([$ok, $m]), "\n";
    }
}
foreach (['parse_str', 'mb_parse_str'] as $f) {
    try { $f("a=1\0&b=2", $o); echo json_encode($o), "\n"; } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
}
$warned = [];
set_error_handler(function ($no, $text) use (&$warned) { $warned[] = "$no $text"; return true; });
$check = function ($what, $s) use (&$warned) {
    foreach (['parse_str', 'mb_parse_str'] as $f) {
        $f($s, $o);
        echo "$what $f: ", count($o), ' ', implode(',', array_map(fn($k) => strlen($k) > 9 ? strlen($k) . trim($k, '_') : $k, array_slice(array_keys($o), 0, 3))), ' ', levels($o), ' ', implode(' | ', $warned), "\n";
        $warned = [];
    }
};
foreach ([1, 63, 64, 65, 1000, 200000] as $n) {
    $check("$n levels", 'first=1&a' . str_repeat('[]', $n) . '=1&last=2');
    $check("$n keyed", 'a=old&a' . str_repeat('[k]', $n) . '=1&last=2');
}
$check('open brackets', 'a' . str_repeat('[', 200000) . '=1');
$check('1000 variables', implode('&', array_map(fn($i) => "v$i=1", range(1, 1000))));
$check('1001 variables', implode('&', array_map(fn($i) => "v$i=1", range(1, 1001))));
$check('1000 of one', str_repeat('a[]=1&', 1000));
$check('1001 of one', str_repeat('a[]=1&', 1001));
foreach (['0', '1', 'stderr'] as $shown) {
    ini_set('display_errors', $shown);
    $check("display_errors=$shown", 'a' . str_repeat('[]', 65) . '=1&a[]=2&b' . str_repeat('[]', 70) . '=1');
}
