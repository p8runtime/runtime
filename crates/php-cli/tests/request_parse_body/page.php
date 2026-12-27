<?php
function short($v) { return is_array($v) ? array_combine(array_map('short', array_keys($v)), array_map('short', $v)) : (is_string($v) && strlen($v) > 60 ? strlen($v) . ' bytes' : $v); }
$input = null;
foreach (explode(',', $_GET['do']) as $do) try {
    switch ($do) {
        case 'parse': [$post, $files] = request_parse_body(json_decode($_GET['opts'] ?? 'null', true));
            foreach ($files as &$f) $f['tmp_name'] = $f['tmp_name'] === '' ? '' : (is_uploaded_file($f['tmp_name']) ? file_get_contents($f['tmp_name']) : 'gone');
            echo json_encode([short($post), $files]), "\n"; break;
        case 'input': echo json_encode(short(file_get_contents('php://input'))), "\n"; break;
        case 'some': echo json_encode(fread($input = fopen('php://input', 'r'), 3)), "\n"; break;
        case 'globals': echo json_encode([$_POST, array_keys($_FILES)]), "\n"; break;
        // One stream, a step at a time: what a read gives, and where it leaves the stream.
        case 'open': $input = fopen('php://input', 'r'); break;
        case 'more': echo strlen(fread($input, 30000)), feof($input) ? ' eof' : '', ' at ', ftell($input), ' ', stream_get_meta_data($input)['unread_bytes'], "\n"; break;
        // What a line read takes when it was read ahead, and a smaller chunk (php_stream_fill_read_buf).
        case 'mix': fread($input, 1); stream_get_contents($input, 1, 2); echo json_encode(fgets($input)), "\n"; break;
        case 'four': case 'one': echo stream_set_chunk_size($input, $do === 'one' ? 1 : 4), "\n"; break;
        case 'line': echo strlen(fgets($input)), ' at ', ftell($input), "\n"; break;
        case 'start': case 'back': case 'end': case 'past': case 'before':
            [$to, $whence] = ['start' => [0, SEEK_SET], 'back' => [-2, SEEK_CUR], 'end' => [0, SEEK_END], 'past' => [90000, SEEK_SET], 'before' => [-1, SEEK_SET]][$do];
            echo $do, ' ', fseek($input, $to, $whence), ' ', ftell($input), "\n"; break;
        case 'about': echo json_encode([stream_get_meta_data($input), fstat($input), @fwrite($input, 'x')]), "\n"; break;
        // An upload moved away, and a new file where it was; one left behind by a fatal error; what is there in the next request.
        case 'move': $f = request_parse_body()[1]['f']['tmp_name'];
            echo json_encode([move_uploaded_file($f, __DIR__ . '/moved'), is_uploaded_file($f), file_get_contents(__DIR__ . '/moved')]), "\n";
            file_put_contents($f, 'new'); file_put_contents(__DIR__ . '/last', $f); break;
        case 'fatal': case 'refused':
            $f = $_FILES['f']['tmp_name'] ?? request_parse_body()[1]['f']['tmp_name']; file_put_contents(__DIR__ . '/last', $f); echo json_encode(file_exists($f)), "\n";
            ini_set('display_errors', '0'); eval('class A { abstract function f(); }'); break;
        // The uploads of a request a router declined.
        case 'up': $f = $_FILES['f']; echo json_encode([$f['error'], is_uploaded_file($f['tmp_name']), file_exists($f['tmp_name']), move_uploaded_file($f['tmp_name'], __DIR__ . '/moved'), file_get_contents(__DIR__ . '/moved')]), "\n"; break;
        case 'note': file_put_contents(__DIR__ . '/last', $_FILES['f']['tmp_name']); echo json_encode(file_exists($_FILES['f']['tmp_name'])), "\n"; break;
        case 'last': $f = file_get_contents(__DIR__ . '/last'); echo json_encode(file_exists($f)), "\n"; @unlink($f); break;
        case 'sizes': foreach (['010', '0x10', '1.5M', '9223372036854775808', '-1', '', '1k', ' 2M ', '0b11', '0o17', '1x', 'M', '0z1', '8589934592G'] as $s) echo json_encode($s), ' ', ini_parse_quantity($s), "\n"; break;
    }
} catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
