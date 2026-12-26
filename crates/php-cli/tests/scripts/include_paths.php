<?php
// Which file an include runs, and the path it goes by (__FILE__, __DIR__,
// _once), when folders are links, move or are refused while the script runs:
// the folders of files already included may be known, but not wrongly.

$base = realpath(sys_get_temp_dir()) . "/p8-include-paths-" . getmypid();
define("BASE", $base);
mkdir($base);
register_shutdown_function(function () use ($base) {
    $clear = function ($dir) use (&$clear) {
        @chmod($dir, 0755);
        foreach (array_diff(scandir($dir), [".", ".."]) as $name) {
            $path = "$dir/$name";
            is_dir($path) && !is_link($path) ? $clear($path) : unlink($path);
        }
        rmdir($dir);
    };
    $clear($base);
});
// (An include that finds nothing gives two warnings; the first says why.)
set_error_handler(function ($no, $message) {
    if (!str_contains($message, "Failed to open stream")) echo "  [", str_replace(BASE, "", $message), "]\n";
    return true;
});

// One source for every file: it is known only by where it is.
const SOURCE = '<?php echo "  ", str_replace(BASE, "", __FILE__), " in ", str_replace(BASE, "", __DIR__) ?: "/", "\n"; return 1;';
function file_at($path) {
    is_dir(dirname(BASE . $path)) || mkdir(dirname(BASE . $path), 0755, true);
    file_put_contents(BASE . $path, SOURCE);
}
function run($label, $path) {
    echo "$label: ", str_replace(BASE, "", $path), "\n";
    include $path;
}
function once($path) { var_dump(include_once BASE . $path); }

echo "== spelled in several ways\n";
file_at("/app/lib/one.php");
file_at("/app/lib/two.php");
file_at("/app/top.php");
foreach (["/app/lib/one.php", "/app/lib/two.php", "/app/lib/../lib/./one.php", "//app///lib//two.php", "/app/lib/../../app/lib/../top.php", "/../..$base/app/top.php"] as $path) {
    run("plain", str_starts_with($path, "/../") ? $path : BASE . $path);
}
once("/app/lib/one.php");
once("/app/./lib/../lib/one.php");
once("/app/lib/three.php");
file_at("/app/lib/three.php");
once("/app/lib/three.php");

echo "== not a file\n";
foreach (["/app/lib", "/app/lib/", "/app/lib/one.php/", "/app/lib/one.php/.", "/app/lib/one.php/../two.php", "/app/lib/.", "/app/lib/.."] as $path) {
    run("none", BASE . $path);
}

echo "== links\n";
file_at("/other/deep/one.php");
file_at("/other/top.php");
symlink("$base/other/deep", "$base/app/link");
symlink("../other/deep/one.php", "$base/app/file-link.php");
symlink("nowhere.php", "$base/app/dangling.php");
symlink("loop-b", "$base/app/loop-a");
symlink("loop-a", "$base/app/loop-b");
run("a folder", "$base/app/link/one.php");
run("above a link's folder", "$base/app/link/../top.php");
run("above a real folder", "$base/app/lib/../top.php");
run("a file", "$base/app/file-link.php");
run("dangling", "$base/app/dangling.php");
run("a loop", "$base/app/loop-a");
run("a loop's folder", "$base/app/loop-a/one.php");
once("/other/deep/one.php");
once("/app/link/one.php");
once("/app/file-link.php");
unlink("$base/app/file-link.php");
symlink("lib/two.php", "$base/app/file-link.php");
run("the file's link changed", "$base/app/file-link.php");
unlink("$base/app/link");
symlink("lib", "$base/app/link");
run("the folder's link changed", "$base/app/link/one.php");

echo "== folders that move\n";
foreach (["a", "b"] as $release) {
    mkdir("$base/$release/lib/sub", 0755, true);
    $release == "a" ? file_at("/a/lib/sub/x.php") : link("$base/a/lib/sub/x.php", "$base/b/lib/sub/x.php");
}
run("a", "$base/a/lib/sub/x.php");
run("b", "$base/b/lib/sub/x.php");
rename("$base/a", "$base/old");
run("a, gone", "$base/a/lib/sub/x.php");
symlink("b", "$base/a");
run("a, a link to b now", "$base/a/lib/sub/x.php");
unlink("$base/a");
rename("$base/old", "$base/a");
run("a, back", "$base/a/lib/sub/x.php");
mkdir("$base/empty");
run("an empty folder", "$base/empty/x.php");
rmdir("$base/empty");
symlink("b/lib/sub", "$base/empty");
run("a link where it was", "$base/empty/x.php");

echo "== while a fiber and a stream wrapper are at it\n";
$swap = function () use ($base) {
    static $n = 0;
    if ($n++ % 2) {
        unlink("$base/a");
        rename("$base/old", "$base/a");
    } else {
        rename("$base/a", "$base/old");
        symlink("b", "$base/a");
    }
};
$fiber = new Fiber(function () use ($base) {
    foreach (["first", "moved", "back"] as $label) {
        run($label, "$base/a/lib/sub/x.php");
        Fiber::suspend();
    }
});
$fiber->start();
$swap();
$fiber->resume();
$swap();
$fiber->resume();
class Swapping {
    public $context;
    private $code;
    private $at = 0;
    function stream_open($path) {
        run("in the wrapper, before", BASE . "/a/lib/sub/x.php");
        $GLOBALS["swap"]();
        $this->code = '<?php run("the wrapper\'s code", BASE . "/a/lib/sub/x.php");';
        return true;
    }
    function stream_read($n) { $s = substr($this->code, $this->at, $n); $this->at += strlen($s); return $s; }
    function stream_eof() { return $this->at >= strlen($this->code); }
    function stream_stat() { return []; }
    function stream_set_option() { return false; }
}
stream_wrapper_register("swapping", "Swapping");
include "swapping://code";
$swap();
run("after it", "$base/a/lib/sub/x.php");

echo "== a relative path\n";
file_at("/b/lib/sub/y.php");
chdir("$base/a/lib");
run("from a", "./sub/x.php");
chdir("$base/b/lib");
run("from b", "./sub/x.php");
run("above", "../lib/sub/x.php");
set_include_path("$base/a/lib/sub:$base/b/lib/sub");
run("a's, by include_path", "x.php");
run("b's, by include_path", "y.php");

echo "== a folder that refuses\n";
// (Refuses nobody to the superuser, for whom there is nothing to see.)
function refused($label, $folder, $path) {
    chmod(BASE . $folder, 0);
    if (@file_get_contents(BASE . $path) !== false) {
        echo "$label: $path\n  [include(): Failed opening '$path' for inclusion (include_path='", str_replace(BASE, "", get_include_path()), "')]\n";
    } else {
        run($label, BASE . $path);
    }
    chmod(BASE . $folder, 0755);
    run("$label, again", BASE . $path);
}
refused("its folder", "/a/lib/sub", "/a/lib/sub/x.php");
refused("one above", "/a/lib", "/a/lib/sub/x.php");
mkdir("$base/b/shut");
refused("one gone through", "/b/shut", "/b/shut/../lib/sub/x.php");
clearstatcache(true);
run("cleared", "$base/b/lib/sub/x.php");
echo "done\n";
