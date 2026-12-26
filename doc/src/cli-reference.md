# CLI reference

The general syntax of the `btdt` command-line interface is:

```sh
btdt <SUBCOMMAND> [OPTIONS]
```

The available subcommands are described below.

## clean

```sh
btdt clean [OPTIONS] --cache <CACHE>
```

Clean old entries from a local cache.

### `-c <CACHE>`, `--cache <CACHE>`

Path to the local cache directory to clean.

### `--max-age <DURATION>`

Maximum age (e.g. `7d`, `48h`, `1d 12h`) of cache entries to keep. Cache entries not accessed within this duration will
be
deleted.

### `--max-size <SIZE>`

Maximum total size (e.g. `10GiB`, `500MB`) of the cache. If the cache exceeds this size, the least recently used caches
are deleted until the total size is below this limit.

## hash

```sh
btdt hash <PATHS>
```

Calculate the hash of files and/or directories and print it to the standard output.

## help

```sh
btdt help [SUBCOMMAND]
```

Print general help or help for a specific subcommand.

## restore

```sh
btdt restore [OPTIONS] --keys <KEYS> --cache <CACHE> <DESTINATION_DIR>
```

Restore cached data from a cache to `<DESTINATION_DIR>`.
The first key that exists in the cache is used.

The result of the cache lookup is indicated via the exit code:

- `0`: Data was successfully restored from the cache using the primary (first listed) key.
- `1`: General error.
- `2`: Error in the command invocation or arguments.
- `3`: Files were **restored**, but not using the primary key (i.e., a fallback key was used).
- `4`: No cache entry found for any of the specified keys.

### `-a <AUTH_TOKEN_FILE>`, `--auth-token-file <AUTH_TOKEN_FILE>`

Path to a file containing the authentication token for accessing a remote cache.

> [!IMPORTANT]
> The file must be readable only by the user running `btdt`, i.e., it should have permissions `0600`.

### `-c <CACHE>`, `--cache <CACHE>`

Path to the cache (local directory or remote cache URL).

### `-k <KEYS>`, `--keys <KEYS>`

Comma-separated list of cache keys to try in order. This argument may also be repeated to specify multiple keys.

### `--root-cert <ROOT_CERT>`

Root certificates (in PEM format) to trust for remote caches (instead of system's root certificates).

### `--success-rc-on-any-key`

Exit with success status code if any key is found in the cache.

Usually, the success exit code is only returned if the primary key (i.e. first listed key) is found in the cache, and 3
is returned if another key was restored.

## store

```sh
btdt store [OPTIONS] --keys <KEYS> --cache <CACHE> <SOURCE_DIR>
```

Store data from `<SOURCE_DIR>` into the cache under the specified keys.

Files named `.btdtignore` can be used to exclude files from the cache. The syntax follows
the [`.gitignore` specification](https://git-scm.com/docs/gitignore).

### `-a <AUTH_TOKEN_FILE>`, `--auth-token-file <AUTH_TOKEN_FILE>`

Path to a file containing the authentication token for accessing a remote cache.

> [!IMPORTANT]
> The file must be readable only by the user running `btdt`, i.e., it should have permissions `0600`.

### `-c <CACHE>`, `--cache <CACHE>`

Path to the cache (local directory or remote cache URL).

### `--compression <algorithm>`

Compression algorithm to use. A comma-separated list of parameter assignments can be added, where each parameter assignment is of the form `parameter=value`.

Supported algorithms:

- `none`, `uncompressed`: do not use compression,
- `brotli` with parameters `q` (quality from 0 to 5, default 5), `lgwin` (base-2 logarithm of the window size from 10 to 24, default 22), and `t` (maximum number of 4 MiB input chunks compressed in parallel, default the number of CPUs).
  Values of `t` above the number of CPUs use more memory, but do not add threads.
  With `t=1`, the input is compressed as a whole by a single thread, which compresses better.

Examples:

```
--compression none
--compression brotli
--compression brotli,q=3
--compression brotli,q=3,lgwin=24
--compression brotli,q=3,lgwin=24,t=4
```

### `-k <KEYS>`, `--keys <KEYS>`

Comma-separated list of cache keys to store the cached data under.
This argument may also be repeated to specify multiple keys.

### `--root-cert <ROOT_CERT>`

Root certificates (in PEM format) to trust for remote caches (instead of system's root certificates).
