local({
    project <- Sys.getenv("KARYOFORGE_RENV_PROJECT")
    Sys.unsetenv(c("KARYOFORGE_RENV_PROJECT", "R_PROFILE_USER"))
    if (!nzchar(project) || !file.exists(file.path(project, "renv.lock"))) {
        stop("The selected renv project has no renv.lock")
    }
    renv::load(project = project)
})
