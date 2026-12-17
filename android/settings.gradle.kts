pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

check(JavaVersion.current() == JavaVersion.VERSION_25) {
    "Android builds require JDK 25. Run ./scripts/setup-dev.sh and apply its JAVA_HOME export."
}
val jlinkName = if (System.getProperty("os.name").startsWith("Windows")) "jlink.exe" else "jlink"
check(file("${System.getProperty("java.home")}/bin/$jlinkName").canExecute()) {
    "Android builds require a full JDK 25 with jlink, not an IDE-bundled runtime. " +
        "Run ./scripts/setup-dev.sh and apply its JAVA_HOME export."
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "Fieldlog"
include(":app")
