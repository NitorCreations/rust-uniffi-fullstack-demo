plugins {
    alias(libs.plugins.android.application) apply false
    alias(libs.plugins.kotlin.compose) apply false
}

tasks.register<Exec>("ktlintFormat") {
    group = "formatting"
    description = "Formats handwritten Kotlin sources and Gradle Kotlin scripts with ktlint."
    workingDir(layout.projectDirectory)
    commandLine("bash", "./ktlint.sh")
}
