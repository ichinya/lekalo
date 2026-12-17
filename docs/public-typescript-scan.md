# Public TypeScript observed scan

The TypeScript adapter maintains the implementation, tests and instructions for this feature. [Read the package documentation](https://github.com/ichinya/lekalo-typescript/blob/main/docs/public-typescript-scan.md).

On Linux, confined adapter execution (`lekalo scan`) requires `bubblewrap` (`/usr/bin/bwrap`; `prlimit` from `util-linux` applies optional resource bounds inside the namespace — see [adapter confinement](adapter-confinement.md)).
