# larp runtime and recipe migration

The Night Drive launcher uses the [larp runtime](https://github.com/larpcity/larp). See the [launcher guide](../tools/launcher/README.md) for profiles and graphics preparation, or [build and packaging](release-packaging.md) for the larp source revision and build instructions.

## Import recipes from an earlier Night Drive installation

The catalog converter reads locally recorded pipeline descriptions and shader inputs from the earlier Victory runtime. It does not copy compiled shaders or driver pipeline blobs. Install Python 3.11 or later and select a new output folder outside the checkout:

```powershell
python tools/launcher/larp_catalog.py <Victory-pipelines-folder> <new-larp-catalog-folder>
```

The default converts the startup shortlist. Use `--slow` to include recorded slow pipelines or `--all` to convert all recorded pipelines. In **Smoother play**, choose **Import recipes…** and select `created-pipelines.bin` in the converted folder. The launcher imports every scope it finds in that folder. Select your preparation scope after importing.

Keep these catalogs private: they contain game shader inputs. Compile them locally using **Prepare pipelines**.