<?php
foreach (explode(',', $_GET['do']) as $do) try {
    switch ($do) {
        case 'parse': [$post, $files] = request_parse_body(json_decode($_GET['opts'] ?? 'null', true));
            foreach ($files as &$f) $f['tmp_name'] = $f['tmp_name'] === '' ? '' : (is_uploaded_file($f['tmp_name']) ? file_get_contents($f['tmp_name']) : 'gone');
            echo json_encode([$post, $files]), "\n"; break;
        case 'input': echo json_encode(file_get_contents('php://input')), "\n"; break;
        case 'some': echo json_encode(fread($in = fopen('php://input', 'r'), 3)), "\n"; break;
        case 'globals': echo json_encode([$_POST, array_keys($_FILES)]), "\n"; break;
    }
} catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
