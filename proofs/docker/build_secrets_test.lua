-- BuildKit secrets on `docker.build`. The motivating case is a production Dockerfile that reads a
-- private registry token via `RUN --mount=type=secret,id=…`: without secrets support such an image
-- cannot be built by a proof at all, so the SUT has to be a hand-built artifact and the suite stops
-- proving what CI publishes.
--
-- A build arg is NOT a substitute, and the last proof here is the one that says why: build args are
-- recorded in image history, secrets are not.

-- Validation is hermetic — no daemon needed to reject a malformed spec.
prova.group("secret spec validation", function(g)
  g:test("a secret needs exactly one source", function(t)
    local dir = t:tempdir()
    fs.write(dir .. "/Dockerfile", "FROM scratch\n")

    local ok, err = pcall(function()
      docker.build{ context = dir, secrets = { tok = { env = "A", value = "b" } } }
    end)
    t:expect(ok):is_falsy()
    t:expect(tostring(err)):contains("exactly one of")
  end)

  g:test("a bare string is refused rather than guessed", function(t)
    -- Ambiguous between a path and a literal, and guessing wrong either leaks the value or mounts
    -- the wrong bytes. The error must name the shape it wants.
    local dir = t:tempdir()
    fs.write(dir .. "/Dockerfile", "FROM scratch\n")

    local ok, err = pcall(function()
      docker.build{ context = dir, secrets = { tok = "a-literal-token" } }
    end)
    t:expect(ok):is_falsy()
    t:expect(tostring(err)):contains("must be a table")
  end)

  g:test("a missing secret file fails before the builder runs", function(t)
    local dir = t:tempdir()
    fs.write(dir .. "/Dockerfile", "FROM scratch\n")

    local ok, err = pcall(function()
      docker.build{ context = dir, secrets = { tok = { file = dir .. "/nope" } } }
    end)
    t:expect(ok):is_falsy()
    t:expect(tostring(err)):contains("does not exist")
  end)
end)

prova.group("secrets reach the build", { requires = { "docker" } }, function(g)
  -- One Dockerfile shape for every source: consume the secret and prove its content, so a secret
  -- that arrives empty or unmounted fails the build rather than passing silently.
  --
  -- The RUN names its own context dir, so no two builds here are ever the same step. BuildKit runs one step for two
  -- identical builds in flight at once, `nocache` or not, and a secret's value is no part of what makes them identical:
  -- a wrong secret beside the right one's build passed on its result ("a wrong secret built anyway").
  local function context_reading(id, first)
    local dir = fs.tempdir()
    fs.write(
      dir .. "/Dockerfile",
      "FROM busybox\n"
        .. "RUN --mount=type=secret,id="
        .. id
        .. " : "
        .. dir
        .. "; "
        .. (first and first .. "; " or "")
        .. "test \"$(cat /run/secrets/"
        .. id
        .. ")\" = expected-token\n"
    )
    return dir
  end

  g:test("from a literal value", function(t)
    local dir = context_reading("tok")
    t:defer(function() fs.remove_all(dir) end)

    local ref = docker.build{
      context = dir,
      tag = "prova-secret-value:test",
      secrets = { tok = { value = "expected-token" } },
      nocache = true, -- else a cached layer proves nothing about this run's secret
    }
    t:expect(ref):equals("prova-secret-value:test")
  end)

  g:test("from a file", function(t)
    local dir = context_reading("tok")
    t:defer(function() fs.remove_all(dir) end)
    local secret_file = t:tempdir() .. "/token"
    fs.write(secret_file, "expected-token")

    local ref = docker.build{
      context = dir,
      tag = "prova-secret-file:test",
      secrets = { tok = { file = secret_file } },
      nocache = true,
    }
    t:expect(ref):equals("prova-secret-file:test")
  end)

  g:test("a wrong secret fails the build, so the assertion is real", function(t)
    -- Without this, every test above would also pass if the secret were never mounted and the
    -- Dockerfile's `test` silently succeeded.
    local dir = context_reading("tok")
    t:defer(function() fs.remove_all(dir) end)

    local ok = pcall(function()
      docker.build{
        context = dir,
        tag = "prova-secret-wrong:test",
        secrets = { tok = { value = "the-wrong-token" } },
        nocache = true,
      }
    end)
    t:expect(ok):is_falsy()
  end)

  g:test("a wrong secret fails though the right one's build runs beside it", function(t)
    local slow = context_reading("tok", "sleep 5")
    local wrong = context_reading("tok", "sleep 5")
    t:defer(function() fs.remove_all(slow) fs.remove_all(wrong) end)
    fs.write(slow .. "/token", "expected-token")
    -- The right build, in the background: its exit is written beside it, and its log says when its RUN has begun.
    local log, ended = slow .. "/log", slow .. "/ended"
    local right = shell.spawn({ "sh", "-c",
      'docker build --progress=plain --no-cache --secret id=tok,src="$0/token" "$0" > "$0/log" 2>&1; echo $? > "$0/ended"', slow })
    t:defer(function() right:stop() end)
    t:expect(prova.retry(function()
      return fs.exists(log) and fs.read(log):find("RUN --mount", 1, true) ~= nil
    end, { timeout = "60s", every = "100ms" }), "the right build reached its RUN"):is_true()

    local ok = pcall(docker.build, { context = wrong, tag = "prova-secret-beside:test",
      secrets = { tok = { value = "the-wrong-token" } }, nocache = true })
    t:expect(ok, "the wrong secret built"):is_falsy()
    prova.retry(function() return fs.exists(ended) end, { timeout = "60s", every = "100ms" })
    t:expect(fs.read(ended), "the right one still builds: " .. fs.read(log)):contains("0")
  end)

  g:test("the inline secret's temp file does not outlive the build", function(t)
    -- An inline secret is staged in a dir of this run's own scratch root, `<scratch>/prova/run-<pid>/<dir>/<id>` (the
    -- root every fs.tempdir sits in), so the search is that root. It used to search `$TMPDIR/prova-*/tok`, where no
    -- secret has been staged since scratch dirs moved under the run root, so it found only its decoy and passed whether
    -- or not the secret was removed. A root is one process's own, so a second copy of the suite (the release profile's
    -- coverage row) can't take this one's decoy, as it did at the old shared path (0.30.25's release gate: "expected
    -- length 1, got 0"). The id is this row's alone, so a sibling row's secret in the same run is never counted.
    local id = "tok_cleanup"
    local dir = context_reading(id)
    t:defer(function() fs.remove_all(dir) end)

    -- A decoy makes the search self-verifying: it is staged the way the secret is (an fs.tempdir is the same function's
    -- dir), so "found nothing" can't mean "looked in the wrong place with the wrong pattern".
    local decoy_dir = fs.tempdir()
    t:defer(function() fs.remove_all(decoy_dir) end)
    local run_root = decoy_dir:match("^(.*)/[^/]+$")
    local decoy = decoy_dir .. "/" .. id
    fs.write(decoy, "decoy")
    t:expect(fs.glob(run_root, "*/" .. id)):contains(decoy)

    docker.build{
      context = dir,
      tag = "prova-secret-cleanup:test",
      secrets = { [id] = { value = "expected-token" } },
      nocache = true,
    }

    -- The same search now finds the decoy and nothing else: no leftover file holds the secret.
    local found = fs.glob(run_root, "*/" .. id)
    t:expect(found):has_length(1)
    t:expect(found[1]):equals(decoy)
  end)

  g:test("a secret is not recorded in image history, unlike a build arg", function(t)
    -- The substantive reason this feature exists rather than telling people to use buildargs.
    local dir = fs.tempdir()
    t:defer(function() fs.remove_all(dir) end)
    fs.write(
      dir .. "/Dockerfile",
      "FROM busybox\n"
        .. "ARG LEAKY\n"
        .. "RUN --mount=type=secret,id=tok test -s /run/secrets/tok && echo $LEAKY > /tmp/x\n"
    )

    docker.build{
      context = dir,
      tag = "prova-secret-history:test",
      buildargs = { LEAKY = "arg-is-visible" },
      secrets = { tok = { value = "secret-is-not-visible" } },
      nocache = true,
    }

    local history = shell.run({
      "docker", "history", "--no-trunc", "--format", "{{.CreatedBy}}", "prova-secret-history:test",
    })
    t:expect(history.stdout):contains("arg-is-visible")
    t:expect(history.stdout):never():contains("secret-is-not-visible")
  end)
end)
