<!-- brief -->
{claim}

Make the release files of this checkout name version {version}. It is commit {head} of `{branch}`, the release pull request #{pr}.

- `{manifest}`: the package's version is {version}.
{lock}{changelog}
Change only {files}. Commit once, with the message `chore(release): v{version}`.
Do not push, open a pull request, tag, merge, publish or deploy anything. If the files cannot say {version} without other changes, change nothing and say why.

<!-- lock -->
- `{lock}`: the entry of `{package}` says {version}. Change nothing else in it.

<!-- changelog -->
- `{changelog}`: the newest version heading is {version}, in the file's own format. Keep the entries under it.
