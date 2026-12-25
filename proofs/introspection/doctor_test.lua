--- `prova doctor` and `prova strays`: what is wrong with this host's setup for prova, and the act that fixes its one
--- line today. These proofs never read the host's LaunchServices (a dump is the host's, and slow): they hold the verbs'
--- shape, while the decision (which entries are strays, which roots are indexed) is held by cmd_strays's and cmd_doctor's unit rows.

prova.test("doctor and strays refuse an unknown option by name, with their usage", function(t)
  local doctor = shell.run({ prova.bin, "doctor", "--nope" }, { merge_stderr = true })
  t:expect(doctor.code, "a usage error"):equals(2)
  t:expect(doctor.stdout, "the option is named"):contains('"--nope"')
  t:expect(doctor.stdout, "the line it checks is listed"):contains("stray-bundles")
  t:expect(doctor.stdout, "Spotlight's line is listed"):contains("spotlight-roots")

  local strays = shell.run({ prova.bin, "strays", "--nope" }, { merge_stderr = true })
  t:expect(strays.code, "a usage error"):equals(2)
  t:expect(strays.stdout, "its act is taught"):contains("prova strays clear")
end)

prova.test("doctor and strays are advertised and learned", function(t)
  local help = shell.run({ prova.bin, "--help" }, { merge_stderr = true })
  t:expect(help.stdout, "doctor is in --help"):contains("prova doctor")
  t:expect(help.stdout, "strays is in --help"):contains("prova strays")
  for _, verb in ipairs({ "doctor", "strays" }) do
    local learn = shell.run({ prova.bin, "learn", verb }, { merge_stderr = true })
    t:expect(learn.code, "learn " .. verb .. " resolves"):equals(0)
    t:expect(learn.stdout, "its topic teaches it"):contains("prova strays clear")
  end
end)

