# Quick start

> [!WARNING]
> ZLUDA is under heavy development. Please report any bugs you run into

## How to get it

ZLUDA evolves quickly, we recommend downloading the [most recent pre-release version](https://github.com/vosen/ZLUDA/releases).
Periodically, we mark a pre-release version as stable, you can download it from the "Releases" section on our [Github page](https://github.com/vosen/ZLUDA).


## Usage

### Windows

[If you are interested in PhysX or GameWorks check here](physx32.html). Instructions below apply to non-PhysX applications. You don't need HIP SDK for PhysX.

You should have a recent AMD GPU driver ("AMD Software: Adrenalin Edition") and [HIP SDK](hip_sdk.html) installed.\
To run your application either:
* (_Recommended_) Use ZLUDA GUI launcher:
  
  Double click **zluda-gui.exe** in ZLUDA folder and select the application you want to run

* (_Recommended_) Use ZLUDA command line launcher:
    ```
    <ZLUDA_DIRECTORY>\zluda.exe -- <APPLICATION> <APPLICATION_ARGUMENTS>
    ```
* Copy all ZLUDA files (including `nvcuda.dll`) from `zluda` (if you downloaded a zip package) or `target\release` (if you built from sources) into a path which your application uses to load CUDA. Paths vary application to application, but usually it's the directory where the .exe file is located


### Linux

Run your application like this:
* Recommended method
    ```
    LD_LIBRARY_PATH="<ZLUDA_DIRECTORY>:$LD_LIBRARY_PATH" <APPLICATION> <APPLICATION_ARGUMENTS>
    ```

    where `<ZLUDA_DIRECTORY>` is the directory which contains ZLUDA-provided `libcuda.so`: `zluda` if you downloaded a prebuilt package or `target/release` if you built from sources.

* Alternative method
    ```
    LD_AUDIT="<ZLUDA_DIRECTORY>/zluda_ld:$LD_AUDIT" <APPLICATION> <APPLICATION_ARGUMENTS>
    ```

    where `<ZLUDA_DIRECTORY>` is the directory which contains ZLUDA-provided `libcuda.so`: `zluda` if you downloaded a prebuilt package or `target/release` if you built from sources.



### macOS

Not supported
