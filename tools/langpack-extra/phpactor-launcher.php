<?php
// Paneldeck language pack (#445): starts the unchanged phpactor.phar (next to this file) on Windows.
//
// phpactor's own start script (bin/phpactor inside the phar) refuses to run without the PHP extension "posix",
// and the Box requirements checker in the phar demands "posix" and "openssl". php.net has no "posix" build for
// Windows, so phpactor never starts there. This launcher does what bin/phpactor does after those checks
// (same autoloader, same Application) and defines the few posix_* functions phpactor may call.
// Nothing in the phar is changed. The extension "mbstring" is loaded by Paneldeck through the php command line.

if (!function_exists('posix_getpid')) {
    function posix_getpid() { return getmypid(); }
}
if (!function_exists('posix_getuid')) {
    function posix_getuid() { return 0; }
}
if (!function_exists('posix_geteuid')) {
    function posix_geteuid() { return 0; }
}
if (!function_exists('posix_kill')) {
    function posix_kill($process_id, $signal) { return false; }
}
if (!function_exists('posix_isatty')) {
    function posix_isatty($file_descriptor) { return false; }
}

if (!extension_loaded('mbstring')) {
    fwrite(STDERR, "phpactor needs the PHP extension mbstring (php_mbstring.dll in the ext folder of the PHP runtime).\n");
    exit(255);
}

$phar = __DIR__ . DIRECTORY_SEPARATOR . 'phpactor.phar';
if (!is_file($phar)) {
    fwrite(STDERR, "phpactor.phar not found next to the launcher.\n");
    exit(255);
}

if (!getenv('PHPACTOR_DEPRECATIONS')) {
    error_reporting(\E_ALL ^ \E_DEPRECATED ^ \E_NOTICE);
}
ini_set('display_errors', 'stderr');

require_once 'phar://' . $phar . '/vendor/autoload.php';

$application = new \Phpactor\Application(realpath('phar://' . $phar . '/vendor'), $phar);
$output = new \Symfony\Component\Console\Output\ConsoleOutput();

try {
    $application->run(null, $output);
} catch (\Exception $e) {
    $application->renderThrowable($e, $output);
    exit(255);
}
