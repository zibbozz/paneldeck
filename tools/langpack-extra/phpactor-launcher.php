<?php
// Paneldeck language pack (#445): starts the unchanged phpactor.phar (next to this file) on Windows.
//
// phpactor's own start script (bin/phpactor inside the phar) refuses to run without the PHP extension "posix",
// and the Box requirements checker in the phar demands "posix" and "openssl". php.net has no "posix" build for
// Windows, so phpactor never starts there. This launcher does what bin/phpactor does after those checks
// (same autoloader, same Application) and defines the few posix_* functions phpactor may call.
// Nothing in the phar is changed. The extension "mbstring" is loaded by Paneldeck through the php command line.
//
// For "language-server" on Windows the launcher also builds the STDIO server itself: with an input stream that does
// not block on the pipe (see PaneldeckPipeInputStream; without it completion never answered) and with settings that
// avoid child processes, which cannot start from the phar on Windows (see PaneldeckWindowsDispatcherFactory).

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

/**
 * Input stream for the language server when STDIN is a Windows pipe.
 *
 * PHP cannot switch an anonymous pipe to non-blocking mode on Windows (stream_set_blocking() fails) and
 * stream_select() always reports it as readable. Amp's ResourceInputStream, which phpactor uses for STDIN, therefore
 * blocks the whole event loop in fread() until the client sends the next message. Requests whose handler gives the
 * loop a turn before it answers never finish while the client waits: textDocument/completion yields after every
 * suggestion, so completion never answered (hover and diagnostics answer without such a pause).
 *
 * This stream never blocks: fstat() of a pipe reports the bytes waiting in it, and only those are read. While nothing
 * is waiting, a timer looks again every few milliseconds. The end of the pipe cannot be told apart from an empty pipe
 * this way; the server still ends on the LSP "exit" notification, and Paneldeck ends the process with its job object.
 */
final class PaneldeckPipeInputStream implements \Amp\ByteStream\InputStream
{
    private const POLL_MS = 5;
    private const CHUNK = 65536;

    /** @var resource|null */
    private $stream;
    private ?\Amp\Deferred $deferred = null;
    private ?string $timer = null;

    /** @param resource $stream */
    public function __construct($stream)
    {
        $this->stream = $stream;
        \stream_set_read_buffer($stream, 0);
    }

    public function read(): \Amp\Promise
    {
        if ($this->deferred !== null) {
            throw new \Amp\ByteStream\PendingReadError();
        }
        $data = $this->poll();
        if ($data !== '') {
            return new \Amp\Success($data);
        }
        $this->deferred = new \Amp\Deferred();
        $this->timer = \Amp\Loop::repeat(self::POLL_MS, function (): void {
            $data = $this->poll();
            if ($data === '') {
                return;
            }
            \Amp\Loop::cancel($this->timer);
            $this->timer = null;
            $deferred = $this->deferred;
            $this->deferred = null;
            $deferred->resolve($data);
        });

        return $this->deferred->promise();
    }

    /** The bytes waiting in the pipe, '' if there are none yet, null once the stream is gone. Never blocks. */
    private function poll(): ?string
    {
        if ($this->stream === null) {
            return null;
        }
        $stat = @\fstat($this->stream);
        if ($stat === false) {
            $this->stream = null;
            return null;
        }
        if ($stat['size'] <= 0) {
            return '';
        }
        $data = @\fread($this->stream, \min($stat['size'], self::CHUNK));
        if ($data === false || ($data === '' && @\feof($this->stream))) {
            $this->stream = null;
            return null;
        }

        return $data;
    }
}

/**
 * Settings phpactor needs on Windows, given to the language server as initializationOptions under the client's own
 * (the client's options win, e.g. Paneldeck's "init_options" for php).
 *
 * The phar lacks the helper program amphp/process starts child processes with on Windows (ProcessWrapper64.exe), so
 * every child process fails there ("Could not start process"): the file watchers inotify/watchman/find (the indexer
 * service then stops with an error and the index stays empty), "outsourced" diagnostics and code actions, and parallel
 * index workers, and the diagnostics of "php -l" (provider "php"). Use the PHP polling watcher, do that work in the
 * server process, and leave out the provider "php" ("outsourced" only exists for outsourced diagnostics).
 *
 * Built-in functions: phpactor completes them from its index of the phpstorm stubs, but on Windows the stubs never get
 * into the index (its default include pattern "/**\/*" does not match paths with a drive letter). The completor for
 * the functions of the running PHP (the PHP runtime of the language pack) fills that gap.
 */
final class PaneldeckWindowsDispatcherFactory implements \Phpactor\LanguageServer\Core\Dispatcher\DispatcherFactory
{
    private const OPTIONS = [
        'indexer.enabled_watchers' => ['php'],
        'indexer.parallel_workers' => 1,
        'language_server.diagnostic_outsource' => false,
        'language_server.code_action_outsource' => false,
        'completion_worse.completor.declared_function.enabled' => true,
    ];

    /** @param array<string, mixed> $options */
    public function __construct(private \Phpactor\LanguageServer\Core\Dispatcher\DispatcherFactory $inner, private array $options)
    {
    }

    public function create(
        \Phpactor\LanguageServer\Core\Server\Transmitter\MessageTransmitter $transmitter,
        \Phpactor\LanguageServerProtocol\InitializeParams $initializeParams
    ): \Phpactor\LanguageServer\Core\Dispatcher\Dispatcher {
        $own = $initializeParams->initializationOptions;
        $initializeParams->initializationOptions = \array_merge($this->options, \is_array($own) ? $own : []);

        return $this->inner->create($transmitter, $initializeParams);
    }

    /**
     * The STDIO language server with PaneldeckPipeInputStream instead of Amp's ResourceInputStream and with the
     * settings above, built like phpactor's own "language-server" command does it (same container, same builder
     * service). Only for "language-server" without --address on Windows with STDIN as a pipe; null otherwise or if
     * phpactor's internals differ from what this expects (then phpactor starts the usual way).
     */
    public static function pipeServer(string $phar, \Symfony\Component\Console\Output\ConsoleOutput $output): ?object
    {
        if (\PHP_OS_FAMILY !== 'Windows') {
            return null;
        }
        $input = new \Symfony\Component\Console\Input\ArgvInput();
        if ($input->getFirstArgument() !== 'language-server' || $input->hasParameterOption('--address')) {
            return null;
        }
        $stat = @\fstat(\STDIN);
        if ($stat === false || ($stat['mode'] & 0170000) !== 0010000) {
            return null;
        }
        try {
            $container = \Phpactor\Phpactor::boot($input, $output, realpath('phar://' . $phar . '/vendor'), $phar);
            $builder = $container->get(\Phpactor\LanguageServer\LanguageServerBuilder::class);
            [$dispatcherFactory, $logger, $stats] = \Closure::bind(function (): array {
                return [$this->dispatcherFactory, $this->logger, $this->stats];
            }, $builder, \Phpactor\LanguageServer\LanguageServerBuilder::class)();

            $options = self::OPTIONS;
            $providers = [];
            foreach ($container->getServiceIdsForTag(\Phpactor\Extension\LanguageServer\LanguageServerExtension::TAG_DIAGNOSTICS_PROVIDER) as $id => $attrs) {
                $providers[] = (string) ($attrs['name'] ?? $id);
            }
            if (\in_array('php', $providers, true)) {
                $options['language_server.diagnostic_providers'] = \array_values(\array_diff($providers, ['php', 'outsourced']));
            }

            return new \Phpactor\LanguageServer\Core\Server\LanguageServer(
                new self($dispatcherFactory, $options),
                $logger,
                new \Phpactor\LanguageServer\Core\Server\StreamProvider\ResourceStreamProvider(
                    new \Phpactor\LanguageServer\Core\Server\Stream\ResourceDuplexStream(
                        new PaneldeckPipeInputStream(\STDIN),
                        new \Amp\ByteStream\ResourceOutputStream(\STDOUT)
                    ),
                    $logger
                ),
                new \Phpactor\LanguageServer\Core\Server\Initializer\RequestInitializer(),
                $stats ?? new \Phpactor\LanguageServer\Core\Server\ServerStats()
            );
        } catch (\Throwable $e) {
            fwrite(STDERR, "Paneldeck launcher: pipe input not available (" . $e->getMessage() . "), starting phpactor the usual way.\n");
            return null;
        }
    }
}

$application = new \Phpactor\Application(realpath('phar://' . $phar . '/vendor'), $phar);
$output = new \Symfony\Component\Console\Output\ConsoleOutput();

$server = PaneldeckWindowsDispatcherFactory::pipeServer($phar, $output);
if ($server !== null) {
    fwrite(STDERR, "Starting language server (Windows pipe input)\n");
    $server->run();
    exit(0);
}

try {
    $application->run(null, $output);
} catch (\Exception $e) {
    $application->renderThrowable($e, $output);
    exit(255);
}
