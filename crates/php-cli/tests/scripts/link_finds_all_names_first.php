<?php
// A class's parent, traits and interfaces are all looked up, in that order and once each, before it is linked
// (zend_do_link_class); until then its name is taken and finds nothing.
function make($n) {
    if ($n[0] === 'I') eval("interface $n {}");
    elseif ($n[0] === 'T') eval("trait $n {}");
    else eval("class $n {}");
}
$do = [];
spl_autoload_register(function ($n) {
    echo "[$n] ";
    isset($GLOBALS['do'][$n]) ? $GLOBALS['do'][$n]($n) : make($n);
});
function attempt($what) {
    try {
        $what();
        echo "declared\n";
    } catch (Throwable $e) {
        echo get_class($e), ': ', $e->getMessage(), ' (line ', $e->getLine(), ")\n";
    }
}
// Each case has its own names: $k is 1, 2, ...
$k = 0;
function code() {
    $k = $GLOBALS['k'];
    return "class C$k extends P$k implements Ia$k, Ib$k { use Ta$k, Tb$k; }";
}
function decl() { eval(code()); }

echo "--- all there to be loaded\n";
$k++;
attempt('decl');
echo get_parent_class("C$k"), ' ', implode(',', class_uses("C$k")), ' ', implode(',', class_implements("C$k")), "\n";

foreach (['P', 'Ta', 'Tb', 'Ia', 'Ib'] as $which) {
    echo "--- $which\n";
    // The autoloader throws, declares nothing, or something else: the class is not declared, and can be later.
    foreach ([
        function ($n) { throw new Exception("no $n"); },
        function ($n) { },
        function ($n) { eval("class Not$n {}"); },
    ] as $loader) {
        $k++;
        $do = [$which . $k => $loader];
        attempt('decl');
        var_dump(class_exists("C$k", false));
        $do = [];
        attempt('decl');
        var_dump(class_exists("C$k", false));
    }
    // It asks for the class being linked: there is none, and no autoloader is asked for it.
    $k++;
    $do = [$which . $k => function ($n) {
        $c = 'C' . $GLOBALS['k'];
        var_dump(class_exists($c), in_array($c, get_declared_classes()));
        try { new $c; } catch (Error $e) { echo $e->getMessage(), ' '; }
        var_dump(@class_alias('ArrayObject', $c));
        make($n);
    }];
    attempt('decl');
    // It needs that class: not found.
    $k++;
    $do = [$which . $k => function ($n) { eval("class $n extends C{$GLOBALS['k']} {}"); }];
    attempt('decl');
}

echo "--- a trait that is none is an exception, before the interfaces are looked up\n";
$k++;
$do = ["Ta$k" => function ($n) { eval("class $n {}"); }];
attempt('decl');
var_dump(class_exists("C$k", false));

echo "--- names of their own\n";
$do = [
    'Px' => function () { eval('class Px extends Py implements Ix { use Tx; }'); },
    'Py' => function () { eval('class Py {}'); },
    'Tx' => function () { eval('trait Tx { use Ty; }'); },
    'Ix' => function () { eval('interface Ix extends Iy {}'); },
];
attempt(function () { eval('class Cx extends Px implements Iz { use Tz; }'); });

echo "--- enum, interface, anonymous class\n";
attempt(function () { eval('enum E implements Ie { use Te; case A; }'); });
attempt(function () { eval('interface Il extends Ig, Ih {}'); });
attempt(function () { return new class extends Pa implements Ij { use Tj; }; });

echo "--- the first autoloader that declares it ends the search\n";
$do = ['Tk' => function () { echo 'nothing '; }];
spl_autoload_register(function ($n) { echo "<$n> "; make($n); });
attempt(function () { eval('class Ck extends Pk implements Ik { use Tk; }'); });
