pluginManagement {
    repositories {
        google()
        mavenCentral {
            providers.environmentVariable("GAPACITIES_MAVEN_CENTRAL_URL").orNull?.let { setUrl(it) }
        }
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral {
            providers.environmentVariable("GAPACITIES_MAVEN_CENTRAL_URL").orNull?.let { setUrl(it) }
        }
    }
}

rootProject.name = "GapacitiesMobile"
include(":app")
