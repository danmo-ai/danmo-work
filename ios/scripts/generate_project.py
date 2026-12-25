#!/usr/bin/env python3
"""Write Danmo.xcodeproj for the iOS app. Sources stay in App/ and Sources/."""

from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "App"
CLIENT = ROOT / "Sources" / "DanmoHubClient"
PROJ = ROOT / "Danmo.xcodeproj"
PROJ.mkdir(exist_ok=True)

app_files = sorted(APP.glob("*.swift"))
client_files = sorted(CLIENT.glob("*.swift"))


def uid(n: int) -> str:
    return f"A1{n:022X}"


# Stable ids
PROJECT = uid(1)
TARGET = uid(2)
SOURCES = uid(3)
FRAMEWORKS = uid(4)
RESOURCES = uid(5)
PRODUCT = uid(6)
MAIN_GROUP = uid(7)
APP_GROUP = uid(8)
CLIENT_GROUP = uid(9)
PRODUCTS_GROUP = uid(10)
PROJECT_CONFIG = uid(11)
TARGET_CONFIG = uid(12)
DEBUG_PROJECT = uid(13)
RELEASE_PROJECT = uid(14)
DEBUG_TARGET = uid(15)
RELEASE_TARGET = uid(16)
INFO = uid(17)

file_refs = []
build_files = []
n = 100
for path in app_files + client_files:
    file_id = uid(n)
    build_id = uid(n + 1)
    n += 2
    rel = path.relative_to(ROOT).as_posix()
    file_refs.append((file_id, path.name, rel))
    build_files.append((build_id, file_id, path.name))

info_ref = INFO

lines = []
w = lines.append
w("// !$*UTF8*$!")
w("{")
w("\tarchiveVersion = 1;")
w("\tclasses = {};")
w("\tobjectVersion = 56;")
w("\tobjects = {")
w("")
w("/* Begin PBXBuildFile section */")
for build_id, file_id, name in build_files:
    w(f"\t\t{build_id} /* {name} in Sources */ = {{isa = PBXBuildFile; fileRef = {file_id} /* {name} */; }};")
w("/* End PBXBuildFile section */")
w("")
w("/* Begin PBXFileReference section */")
w(f"\t\t{PRODUCT} /* Danmo.app */ = {{isa = PBXFileReference; explicitFileType = wrapper.application; includeInIndex = 0; path = Danmo.app; sourceTree = BUILT_PRODUCTS_DIR; }};")
w(f"\t\t{info_ref} /* Info.plist */ = {{isa = PBXFileReference; lastKnownFileType = text.plist.xml; path = Info.plist; sourceTree = \"<group>\"; }};")
for file_id, name, rel in file_refs:
    w(f"\t\t{file_id} /* {name} */ = {{isa = PBXFileReference; lastKnownFileType = sourcecode.swift; path = {rel}; sourceTree = SOURCE_ROOT; }};")
w("/* End PBXFileReference section */")
w("")
w("/* Begin PBXFrameworksBuildPhase section */")
w(f"\t\t{FRAMEWORKS} /* Frameworks */ = {{")
w("\t\t\tisa = PBXFrameworksBuildPhase;")
w("\t\t\tbuildActionMask = 2147483647;")
w("\t\t\tfiles = ();")
w("\t\t\trunOnlyForDeploymentPostprocessing = 0;")
w("\t\t};")
w("/* End PBXFrameworksBuildPhase section */")
w("")
w("/* Begin PBXGroup section */")
w(f"\t\t{MAIN_GROUP} = {{")
w("\t\t\tisa = PBXGroup;")
w("\t\t\tchildren = (")
w(f"\t\t\t\t{APP_GROUP} /* App */,")
w(f"\t\t\t\t{CLIENT_GROUP} /* DanmoHubClient */,")
w(f"\t\t\t\t{PRODUCTS_GROUP} /* Products */,")
w("\t\t\t);")
w("\t\t\tsourceTree = \"<group>\";")
w("\t\t};")
w(f"\t\t{PRODUCTS_GROUP} /* Products */ = {{")
w("\t\t\tisa = PBXGroup;")
w("\t\t\tchildren = (")
w(f"\t\t\t\t{PRODUCT} /* Danmo.app */,")
w("\t\t\t);")
w("\t\t\tname = Products;")
w("\t\t\tsourceTree = \"<group>\";")
w("\t\t};")
w(f"\t\t{APP_GROUP} /* App */ = {{")
w("\t\t\tisa = PBXGroup;")
w("\t\t\tchildren = (")
w(f"\t\t\t\t{info_ref} /* Info.plist */,")
for file_id, name, rel in file_refs:
    if rel.startswith("App/"):
        w(f"\t\t\t\t{file_id} /* {name} */,")
w("\t\t\t);")
w("\t\t\tpath = App;")
w("\t\t\tsourceTree = \"<group>\";")
w("\t\t};")
w(f"\t\t{CLIENT_GROUP} /* DanmoHubClient */ = {{")
w("\t\t\tisa = PBXGroup;")
w("\t\t\tchildren = (")
for file_id, name, rel in file_refs:
    if rel.startswith("Sources/"):
        w(f"\t\t\t\t{file_id} /* {name} */,")
w("\t\t\t);")
w("\t\t\tname = DanmoHubClient;")
w("\t\t\tsourceTree = \"<group>\";")
w("\t\t};")
w("/* End PBXGroup section */")
w("")
w("/* Begin PBXNativeTarget section */")
w(f"\t\t{TARGET} /* Danmo */ = {{")
w("\t\t\tisa = PBXNativeTarget;")
w(f"\t\t\tbuildConfigurationList = {TARGET_CONFIG} /* Build configuration list for PBXNativeTarget \"Danmo\" */;")
w("\t\t\tbuildPhases = (")
w(f"\t\t\t\t{SOURCES} /* Sources */,")
w(f"\t\t\t\t{FRAMEWORKS} /* Frameworks */,")
w(f"\t\t\t\t{RESOURCES} /* Resources */,")
w("\t\t\t);")
w("\t\t\tbuildRules = ();")
w("\t\t\tdependencies = ();")
w("\t\t\tname = Danmo;")
w("\t\t\tproductName = Danmo;")
w(f"\t\t\tproductReference = {PRODUCT} /* Danmo.app */;")
w("\t\t\tproductType = \"com.apple.product-type.application\";")
w("\t\t};")
w("/* End PBXNativeTarget section */")
w("")
w("/* Begin PBXProject section */")
w(f"\t\t{PROJECT} /* Project object */ = {{")
w("\t\t\tisa = PBXProject;")
w("\t\t\tattributes = {")
w("\t\t\t\tBuildIndependentTargetsInParallel = 1;")
w("\t\t\t\tLastSwiftUpdateCheck = 1600;")
w("\t\t\t\tLastUpgradeCheck = 1600;")
w("\t\t\t};")
w(f"\t\t\tbuildConfigurationList = {PROJECT_CONFIG} /* Build configuration list for PBXProject \"Danmo\" */;")
w("\t\t\tcompatibilityVersion = \"Xcode 14.0\";")
w("\t\t\tdevelopmentRegion = \"zh-Hans\";")
w("\t\t\thasScannedForEncodings = 0;")
w("\t\t\tknownRegions = (\"zh-Hans\", en, Base);")
w(f"\t\t\tmainGroup = {MAIN_GROUP};")
w(f"\t\t\tproductRefGroup = {PRODUCTS_GROUP} /* Products */;")
w("\t\t\tprojectDirPath = \"\";")
w("\t\t\tprojectRoot = \"\";")
w("\t\t\ttargets = (")
w(f"\t\t\t\t{TARGET} /* Danmo */,")
w("\t\t\t);")
w("\t\t};")
w("/* End PBXProject section */")
w("")
w("/* Begin PBXResourcesBuildPhase section */")
w(f"\t\t{RESOURCES} /* Resources */ = {{")
w("\t\t\tisa = PBXResourcesBuildPhase;")
w("\t\t\tbuildActionMask = 2147483647;")
w("\t\t\tfiles = ();")
w("\t\t\trunOnlyForDeploymentPostprocessing = 0;")
w("\t\t};")
w("/* End PBXResourcesBuildPhase section */")
w("")
w("/* Begin PBXSourcesBuildPhase section */")
w(f"\t\t{SOURCES} /* Sources */ = {{")
w("\t\t\tisa = PBXSourcesBuildPhase;")
w("\t\t\tbuildActionMask = 2147483647;")
w("\t\t\tfiles = (")
for build_id, file_id, name in build_files:
    w(f"\t\t\t\t{build_id} /* {name} in Sources */,")
w("\t\t\t);")
w("\t\t\trunOnlyForDeploymentPostprocessing = 0;")
w("\t\t};")
w("/* End PBXSourcesBuildPhase section */")
w("")

def project_settings(debug: bool) -> str:
    name = "Debug" if debug else "Release"
    swift = "Debug" if debug else "Release"
    opt = "" if debug else "\n\t\t\t\tSWIFT_COMPILATION_MODE = wholemodule;"
    conditions = "\n\t\t\t\tSWIFT_ACTIVE_COMPILATION_CONDITIONS = DEBUG;" if debug else ""
    return f"""\t\t{DEBUG_PROJECT if debug else RELEASE_PROJECT} /* {name} */ = {{
			isa = XCBuildConfiguration;
			buildSettings = {{
				ALWAYS_SEARCH_USER_PATHS = NO;
				CLANG_ENABLE_MODULES = YES;
				COPY_PHASE_STRIP = NO;
				DEBUG_INFORMATION_FORMAT = dwarf;
				ENABLE_TESTABILITY = YES;
				IPHONEOS_DEPLOYMENT_TARGET = 17.0;
				SDKROOT = iphoneos;
				SWIFT_VERSION = 5.0;{opt}{conditions}
			}};
			name = {name};
		}};"""

def target_settings(debug: bool) -> str:
    name = "Debug" if debug else "Release"
    return f"""\t\t{DEBUG_TARGET if debug else RELEASE_TARGET} /* {name} */ = {{
			isa = XCBuildConfiguration;
			buildSettings = {{
				CODE_SIGN_STYLE = Automatic;
				CURRENT_PROJECT_VERSION = 1;
				GENERATE_INFOPLIST_FILE = NO;
				INFOPLIST_FILE = App/Info.plist;
				LD_RUNPATH_SEARCH_PATHS = "$(inherited) @executable_path/Frameworks";
				MARKETING_VERSION = 0.1.0;
				PRODUCT_BUNDLE_IDENTIFIER = ai.danmo.hub;
				PRODUCT_NAME = "$(TARGET_NAME)";
				SWIFT_EMIT_LOC_STRINGS = YES;
				SWIFT_VERSION = 5.0;
				TARGETED_DEVICE_FAMILY = "1,2";
			}};
			name = {name};
		}};"""

w("/* Begin XCBuildConfiguration section */")
w(project_settings(True))
w(project_settings(False))
w(target_settings(True))
w(target_settings(False))
w("/* End XCBuildConfiguration section */")
w("")
w("/* Begin XCConfigurationList section */")
w(f"\t\t{PROJECT_CONFIG} /* Build configuration list for PBXProject \"Danmo\" */ = {{")
w("\t\t\tisa = XCConfigurationList;")
w("\t\t\tbuildConfigurations = (")
w(f"\t\t\t\t{DEBUG_PROJECT} /* Debug */,")
w(f"\t\t\t\t{RELEASE_PROJECT} /* Release */,")
w("\t\t\t);")
w("\t\t\tdefaultConfigurationIsVisible = 0;")
w("\t\t\tdefaultConfigurationName = Release;")
w("\t\t};")
w(f"\t\t{TARGET_CONFIG} /* Build configuration list for PBXNativeTarget \"Danmo\" */ = {{")
w("\t\t\tisa = XCConfigurationList;")
w("\t\t\tbuildConfigurations = (")
w(f"\t\t\t\t{DEBUG_TARGET} /* Debug */,")
w(f"\t\t\t\t{RELEASE_TARGET} /* Release */,")
w("\t\t\t);")
w("\t\t\tdefaultConfigurationIsVisible = 0;")
w("\t\t\tdefaultConfigurationName = Release;")
w("\t\t};")
w("/* End XCConfigurationList section */")
w("\t};")
w(f"\trootObject = {PROJECT} /* Project object */;")
w("}")

(PROJ / "project.pbxproj").write_text("\n".join(lines) + "\n")
print(f"wrote {PROJ / 'project.pbxproj'}")
