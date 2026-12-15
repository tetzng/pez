.ci.github
| if .pr_run_mode != "skip" then
    error("The release workflow must skip pull requests")
  elif any(.artifacts_matrix.include[];
    .container != null and (.container.image | test("@sha256:[0-9a-f]{64}$") | not)
  ) then
    error("Pin every release container by SHA-256 in dist-workspace.toml")
  else
    true
  end
